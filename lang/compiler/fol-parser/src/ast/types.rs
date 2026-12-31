use std::collections::HashMap;

use super::node::AstNode;
use super::options::OwnershipOption;
use super::syntax::SyntaxNodeId;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct QualifiedPath {
    pub segments: Vec<String>,
    pub syntax_id: Option<SyntaxNodeId>,
    /// Syntax anchor of the final path segment (the segment that names the
    /// referenced symbol); `syntax_id` anchors the root segment.
    pub final_syntax_id: Option<SyntaxNodeId>,
}

impl QualifiedPath {
    pub fn new(segments: Vec<String>) -> Self {
        Self {
            segments,
            syntax_id: None,
            final_syntax_id: None,
        }
    }

    pub fn with_syntax_id(segments: Vec<String>, syntax_id: Option<SyntaxNodeId>) -> Self {
        Self {
            segments,
            syntax_id,
            final_syntax_id: None,
        }
    }

    pub fn with_segment_syntax_ids(
        segments: Vec<String>,
        syntax_id: Option<SyntaxNodeId>,
        final_syntax_id: Option<SyntaxNodeId>,
    ) -> Self {
        Self {
            segments,
            syntax_id,
            final_syntax_id,
        }
    }

    pub fn from_joined(path: &str) -> Self {
        Self {
            segments: path
                .split("::")
                .map(|segment| segment.to_string())
                .collect(),
            syntax_id: None,
            final_syntax_id: None,
        }
    }

    pub fn syntax_id(&self) -> Option<SyntaxNodeId> {
        self.syntax_id
    }

    pub fn final_syntax_id(&self) -> Option<SyntaxNodeId> {
        self.final_syntax_id
    }

    pub fn is_qualified(&self) -> bool {
        self.segments.len() > 1
    }

    pub fn joined(&self) -> String {
        self.segments.join("::")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PointerQualifier {
    Unique,
    Shared,
    /// `ptr[shared, sync, T]`: an `Arc`-backed shared pointer that is thread-safe
    /// (`send`/`share`), so it may cross task boundaries — unlike `Rc`-backed
    /// `ptr[shared, T]` (V3_MEM §8.3).
    SharedSync,
    /// `ptr[raw, T]`: a non-null, read-only foreign address token.
    Raw,
    /// `ptr[raw, mut, T]`: a non-null, writable foreign address token.
    ///
    /// Separate from `Raw` rather than a flag on it, so a match on the
    /// qualifier cannot forget to distinguish them -- constness is an ABI fact
    /// a C caller cannot infer.
    RawMut,
    /// `ptr[weak, T]`: a weak handle to a shared (`ptr[shared, T]`) allocation,
    /// created with `[weak]` and upgraded with `[upg]` (managed pointer family).
    Weak,
}

/// FOL Type system
#[derive(Debug, Clone, PartialEq)]
pub enum FolType {
    // Ordinal types
    Int {
        size: Option<super::options::IntSize>,
        signed: bool,
    },
    Float {
        size: Option<super::options::FloatSize>,
    },
    Char {
        encoding: super::options::CharEncoding,
    },
    Bool,

    // Container types
    Array {
        element_type: Box<FolType>,
        size: Option<usize>,
    },
    Vector {
        element_type: Box<FolType>,
    },
    Sequence {
        element_type: Box<FolType>,
    },
    Matrix {
        element_type: Box<FolType>,
        dimensions: Vec<usize>,
    },
    Set {
        types: Vec<FolType>,
    }, // Tuple-like heterogeneous set
    Map {
        key_type: Box<FolType>,
        value_type: Box<FolType>,
    },
    Channel {
        element_type: Box<FolType>,
    },
    ChannelSender {
        element_type: Box<FolType>,
    }, // chn[tx, T] — a first-class, clone-capable sender endpoint value
    ChannelReceiver {
        element_type: Box<FolType>,
    }, // chn[rx, T] — a first-class, move-only unique receiver endpoint value
    Mutex {
        inner: Box<FolType>,
    }, // mux[T] — a first-class managed mutex over its guarded value (V3_MEM §8.3)
    Relation {
        columns: Vec<FolType>,
    }, // rel[T1, ..., Tn] — a finite relation with positional typed columns

    // Complex types
    Record {
        fields: HashMap<String, FolType>,
    },
    Entry {
        variants: HashMap<String, Option<FolType>>,
    }, // Enum-like

    // Special types
    Optional {
        inner: Box<FolType>,
    }, // opt[T]
    Owned {
        inner: Box<FolType>,
    }, // @T
    Borrowed {
        inner: Box<FolType>,
        /// Named lifetime from `[bor=L]`; `None` for an elided `[bor]`.
        lifetime: Option<String>,
        mutable: bool,
    }, // T[bor], T[mut, bor], T[bor=L]
    Multiple {
        types: Vec<FolType>,
    }, // mul[T1, T2, ...]
    Union {
        types: Vec<FolType>,
    }, // uni[T1, T2, ...]
    Never,
    Any,
    Pointer {
        qualifier: PointerQualifier,
        target: Box<FolType>,
    },
    Error {
        inner: Option<Box<FolType>>,
    },
    Eventual {
        value_type: Box<FolType>,
        /// Recoverable error channel from `evt[T / E]`; `None` for `evt[T]`.
        error_type: Option<Box<FolType>>,
        /// Public parent-scope lifetime from `evt[L, T]` / `evt[L, T / E]`;
        /// `None` when elided as `evt[T]` in a local declaration (V3_MEM §8.1).
        lifetime: Option<String>,
    }, // evt[T], evt[T / E], evt[L, T], evt[L, T / E]
    Limited {
        base: Box<FolType>,
        limits: Vec<AstNode>,
    },
    None,

    // Function types. `env_lifetime` carries the `[bor=L]` environment
    // lifetime of an escaping-closure routine type (V3_MEM section 5.3).
    // `procedure` is true for `{pro (...): T}`, whose values may perform effects.
    Function {
        params: Vec<FolType>,
        return_type: Box<FolType>,
        error_type: Option<Box<FolType>>,
        env_lifetime: Option<String>,
        procedure: bool,
    },

    // Generic and module types
    Generic {
        name: String,
        constraints: Vec<FolType>,
    },
    Module {
        name: String,
    },
    Block {
        name: String,
    },
    Test {
        name: Option<String>,
        access: Vec<String>,
    },
    Package {
        name: String,
    },
    Location {
        name: String,
    },

    // User-defined type reference
    Named {
        syntax_id: Option<SyntaxNodeId>,
        name: String,
    },
    QualifiedNamed {
        path: QualifiedPath,
    },
}

impl FolType {
    pub fn is_builtin_str(&self) -> bool {
        matches!(self, FolType::Named { name, .. } if name == "str")
    }

    pub fn named_text(&self) -> Option<String> {
        match self {
            FolType::Named { name, .. } => Some(name.clone()),
            FolType::QualifiedNamed { path } => Some(path.joined()),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum InquiryTarget {
    SelfValue,
    ThisValue,
    Named(String),
    Quoted(String),
    Qualified(QualifiedPath),
}

impl InquiryTarget {
    pub fn duplicate_key(&self) -> String {
        match self {
            InquiryTarget::SelfValue => "self".to_string(),
            InquiryTarget::ThisValue => "this".to_string(),
            InquiryTarget::Named(name) | InquiryTarget::Quoted(name) => name.clone(),
            InquiryTarget::Qualified(path) => path.joined(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum BindingPattern {
    Name(String, Option<SyntaxNodeId>),
    Rest(String),
    Sequence(Vec<BindingPattern>),
}

impl BindingPattern {
    pub fn is_destructuring(&self) -> bool {
        match self {
            BindingPattern::Name(..) => false,
            BindingPattern::Rest(_) => true,
            BindingPattern::Sequence(parts) => {
                parts.len() != 1 || parts.iter().any(BindingPattern::is_destructuring)
            }
        }
    }

    /// The syntax id of the first name.
    pub fn syntax_id(&self) -> Option<SyntaxNodeId> {
        match self {
            BindingPattern::Name(_, syntax_id) => *syntax_id,
            BindingPattern::Rest(_) => None,
            BindingPattern::Sequence(parts) => parts.iter().find_map(BindingPattern::syntax_id),
        }
    }
}

/// Function/Procedure parameters
#[derive(Debug, Clone, PartialEq)]
pub struct Parameter {
    pub name: String,
    pub param_type: FolType,
    pub is_borrowable: bool,
    pub is_mutable_borrow: bool,
    pub is_mutex: bool,
    /// Declared with the explicit `... T` variadic marker. The parameter's
    /// `param_type` is the collected `seq[T]`; a plain trailing `seq[T]`
    /// parameter is NOT variadic.
    pub is_variadic: bool,
    pub default: Option<AstNode>,
    /// Syntax id of the parameter NAME token, so tooling can locate the
    /// parameter's own declaration span. The resolver derives the parameter
    /// symbol origin from this id. `None` when the parameter was synthesized
    /// without a source name token.
    pub syntax_id: Option<SyntaxNodeId>,
}

/// Generic type parameters
#[derive(Debug, Clone, PartialEq)]
pub struct Generic {
    pub name: String,
    pub constraints: Vec<FolType>,
    /// Syntax id of the name token, so tooling can locate the declaration.
    pub syntax_id: Option<SyntaxNodeId>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordFieldMeta {
    pub default: Option<AstNode>,
    pub options: Vec<super::options::VarOption>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EntryVariantMeta {
    pub default: Option<AstNode>,
    pub options: Vec<super::options::VarOption>,
    /// The ABI discriminant written as `con[tag = 7] NAME`.
    ///
    /// `None` means the variant is numbered by its declaration position, which
    /// is fine inside FOL and refused at the C boundary: inserting a variant
    /// would renumber every later one.
    pub tag: Option<i64>,
    /// Constructor fields written as `con cons(head: T, tail: lst[T])`, in
    /// declaration order. Empty for a plain or payload-typed variant.
    pub fields: Vec<Parameter>,
    /// True when the variant was introduced with `con` rather than `var`/`lab`.
    pub is_constructor: bool,
}

/// Binder keyword of a quantified proposition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Quantifier {
    /// `all x: T, P`
    All,
    /// `exi x: T, P`
    Exi,
}

impl Quantifier {
    pub fn keyword(self) -> &'static str {
        match self {
            Self::All => "all",
            Self::Exi => "exi",
        }
    }
}

/// Propositional connective above the expression ladder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Connective {
    /// `P -> Q`, right-associative.
    Implies,
    /// `P <-> Q`, non-associative.
    Iff,
}

impl Connective {
    pub fn symbol(self) -> &'static str {
        match self {
            Self::Implies => "->",
            Self::Iff => "<->",
        }
    }
}

/// One clause of a `log` body: `label => proposition` or a bare proposition.
#[derive(Debug, Clone, PartialEq)]
pub struct LogClause {
    pub label: Option<String>,
    /// The label token, or the clause's first token when it has no label.
    pub syntax_id: Option<SyntaxNodeId>,
    pub body: AstNode,
}

/// A constructor pattern in a ghost `when` arm or a tactic arm.
#[derive(Debug, Clone, PartialEq)]
pub enum Pattern {
    /// `_`
    Wildcard,
    /// A bare name: a binder, or a constructor without fields. The elaborator
    /// decides which by looking the name up among the scrutinee's constructors.
    Name {
        name: String,
        syntax_id: Option<SyntaxNodeId>,
    },
    /// `ctor(p, ...)`, possibly path-qualified.
    Constructor {
        path: QualifiedPath,
        fields: Vec<Pattern>,
    },
    /// A decimal literal: a `clc` step number.
    Number {
        value: String,
        syntax_id: Option<SyntaxNodeId>,
    },
}

impl Pattern {
    /// Every bare name in the pattern, in source order.
    pub fn names(&self) -> Vec<(&str, Option<SyntaxNodeId>)> {
        let mut out = Vec::new();
        self.collect_names(&mut out);
        out
    }

    fn collect_names<'a>(&'a self, out: &mut Vec<(&'a str, Option<SyntaxNodeId>)>) {
        match self {
            Self::Wildcard | Self::Number { .. } => {}
            Self::Name { name, syntax_id } => out.push((name.as_str(), *syntax_id)),
            Self::Constructor { fields, .. } => {
                for field in fields {
                    field.collect_names(out);
                }
            }
        }
    }
}

/// `thm` declaration options.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ThmOption {
    Export,
    Hidden,
    /// `[axm]`: assumed without proof.
    Axiom,
    /// `[smp]`: joins the `smp` rewrite set.
    Simp,
    /// `[lim = N]`: the theorem's fuel limit.
    Limit(u64),
}

/// A bracketed tactic option: `rev` in `rew[rev] h;`.
#[derive(Debug, Clone, PartialEq)]
pub struct TacticOption {
    pub name: String,
    pub value: Option<AstNode>,
}

/// One tactic statement. The name is a tactic-registry name, not a keyword.
#[derive(Debug, Clone, PartialEq)]
pub struct Tactic {
    pub syntax_id: Option<SyntaxNodeId>,
    pub name: String,
    pub options: Vec<TacticOption>,
    pub args: Vec<TacticArg>,
    pub arms: Vec<TacticArm>,
}

/// A tactic argument: a proposition or term, or a named binding.
#[derive(Debug, Clone, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum TacticArg {
    /// `h`, `nat::add_succ`, `a + b`, `p and q`.
    Term(AstNode),
    /// `h: P = t`, `h: P`, or `x = e` (`hav`, `gen`).
    Binding {
        name: String,
        syntax_id: Option<SyntaxNodeId>,
        statement: Option<Box<AstNode>>,
        value: Option<Box<AstNode>>,
    },
}

impl TacticArg {
    /// The AST nodes the argument holds, in source order.
    pub fn nodes(&self) -> Vec<&AstNode> {
        match self {
            Self::Term(node) => vec![node],
            Self::Binding {
                statement, value, ..
            } => statement
                .iter()
                .chain(value.iter())
                .map(Box::as_ref)
                .collect(),
        }
    }
}

/// `is pattern -> tactic` or `is pattern -> { tactic* };`.
#[derive(Debug, Clone, PartialEq)]
pub struct TacticArm {
    pub pattern: Pattern,
    pub body: Vec<Tactic>,
}

/// `prf { tactic* }`.
#[derive(Debug, Clone, PartialEq)]
pub struct ProofBlock {
    pub syntax_id: Option<SyntaxNodeId>,
    pub tactics: Vec<Tactic>,
}

/// Type definitions for structs/records/entries
#[derive(Debug, Clone, PartialEq)]
pub enum TypeDefinition {
    Record {
        fields: HashMap<String, FolType>,
        field_meta: HashMap<String, RecordFieldMeta>,
        /// Field names in source declaration order. `fields`/`field_meta` are
        /// keyed maps that lose ordering; positional record initialization
        /// binds values to fields using this declaration order.
        field_order: Vec<String>,
        members: Vec<AstNode>,
    },
    Entry {
        variants: HashMap<String, Option<FolType>>,
        variant_meta: HashMap<String, EntryVariantMeta>,
        /// Variant names in source declaration order. `variants`/`variant_meta`
        /// are keyed maps that lose ordering, and a variant's position decides
        /// its discriminant -- a value written to files and sent over wires, so
        /// it cannot be re-derived from whatever order a map iteration gives.
        variant_order: Vec<String>,
        members: Vec<AstNode>,
    },
    Alias {
        target: FolType,
    },
}

/// When statement cases
#[derive(Debug, Clone, PartialEq)]
pub enum WhenCase {
    /// case(condition) { body }
    Case {
        condition: AstNode,
        body: Vec<AstNode>,
    },
    /// is(value) { body } - for value matching
    Is { value: AstNode, body: Vec<AstNode> },
    /// in(range/set) { body } - for range/set matching
    In { range: AstNode, body: Vec<AstNode> },
    /// has(member) { body } - for containment checking
    Has { member: AstNode, body: Vec<AstNode> },
    /// of(type) { body } - for type matching
    Of {
        type_match: FolType,
        body: Vec<AstNode>,
    },
    /// on(channel) { body } - for channel matching
    On {
        channel: AstNode,
        body: Vec<AstNode>,
    },
}

impl WhenCase {
    pub fn body(&self) -> &[AstNode] {
        match self {
            Self::Case { body, .. }
            | Self::Is { body, .. }
            | Self::In { body, .. }
            | Self::Has { body, .. }
            | Self::Of { body, .. }
            | Self::On { body, .. } => body,
        }
    }
}

/// Loop condition types
#[derive(Debug, Clone, PartialEq)]
pub enum LoopCondition {
    /// loop(condition) - while-like loop
    Condition(Box<AstNode>),
    /// loop(var in iterable) - for-like loop
    Iteration {
        var: String,
        /// Syntax id of the binder's name token.
        syntax_id: Option<SyntaxNodeId>,
        type_hint: Option<FolType>,
        iterable: Box<AstNode>,
        condition: Option<Box<AstNode>>,
    },
}

impl LoopCondition {
    /// Whether the condition is the literal `true`.
    pub fn is_always_true(&self) -> bool {
        let Self::Condition(condition) = self else {
            return false;
        };
        let mut condition = condition.as_ref();
        while let AstNode::Commented { node, .. } = condition {
            condition = node;
        }
        matches!(condition, AstNode::Literal(super::Literal::Boolean(true)))
    }

    /// Whether a loop with this condition and `body` never falls through: the
    /// condition always holds and no `break` leaves the loop.
    pub fn never_ends(&self, body: &[AstNode]) -> bool {
        self.is_always_true() && !body.iter().any(AstNode::breaks_loop)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChannelEndpoint {
    Tx,
    Rx,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutineCapture {
    pub name: String,
    pub syntax_id: Option<SyntaxNodeId>,
    pub endpoint: Option<ChannelEndpoint>,
    /// The ownership operation on a value capture (`data[mov]`), if any. A
    /// channel-endpoint capture (`c[tx]`) leaves this `None` and uses
    /// `endpoint` instead; the two are mutually exclusive.
    pub operation: Option<OwnershipOption>,
    /// True for the composite `[mut, bor]` capture: a mutable loan of the
    /// outer binding. Only legal together with `operation == Borrow`.
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct SelectArm {
    pub channel: AstNode,
    pub binding: String,
    pub binding_syntax_id: Option<SyntaxNodeId>,
    pub body: Vec<AstNode>,
}

impl PartialEq<String> for RoutineCapture {
    fn eq(&self, other: &String) -> bool {
        self.endpoint.is_none() && self.name == *other
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct RollingBinding {
    pub name: String,
    pub type_hint: Option<FolType>,
    pub iterable: AstNode,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecordInitField {
    pub syntax_id: Option<SyntaxNodeId>,
    pub name: String,
    pub value: AstNode,
}

/// The declared-standard half of a joined generic bound (`Shape + copy`), as a
/// type reference that can be looked up on its own. The parts share one syntax
/// id, so a bound carries at most one declared standard; the capability parts
/// are compiler-owned and have no symbol to resolve.
pub fn declared_standard_of_constraint(constraint: &FolType) -> Option<FolType> {
    let FolType::Named { name, syntax_id } = constraint else {
        return None;
    };
    let parts = super::options::declared_standard_parts_of_bound(name);
    let [single] = parts.as_slice() else {
        return None;
    };
    if *single == name.as_str() {
        return None;
    }
    // A qualified standard collapsed to `a::b+cap` on the way in, so it is
    // rebuilt as a path rather than a bare name.
    Some(if single.contains("::") {
        FolType::QualifiedNamed {
            path: QualifiedPath::with_syntax_id(
                single.split("::").map(str::to_string).collect(),
                *syntax_id,
            ),
        }
    } else {
        FolType::Named {
            name: (*single).to_string(),
            syntax_id: *syntax_id,
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fol_type_recognizes_builtin_str_without_treating_other_names_as_builtin() {
        assert!(FolType::Named {
            syntax_id: None,
            name: "str".to_string()
        }
        .is_builtin_str());
        assert!(!FolType::Named {
            syntax_id: None,
            name: "String".to_string()
        }
        .is_builtin_str());
        assert!(!FolType::QualifiedNamed {
            path: QualifiedPath::from_joined("pkg::str")
        }
        .is_builtin_str());
    }
}
