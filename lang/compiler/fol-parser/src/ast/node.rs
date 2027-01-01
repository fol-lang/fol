use super::options::{
    asm_decl_visibility, decl_visibility, fun_decl_visibility, fun_options_are_ghost,
    type_decl_visibility, use_decl_visibility, var_decl_visibility, AsmOption, AsmTargetArm,
    BinaryOperator, CallSurface, CharEncoding, CommentKind, ContainerType, DeclOption, FunOption,
    Literal, Promise, StandardKind, TypeOption, UnaryOperator, VarOption,
};
use super::syntax::{ParsedDeclScope, ParsedDeclVisibility, SyntaxNodeId};
use super::types::{
    BindingPattern, ChannelEndpoint, Connective, FolType, Generic, InquiryTarget, LogClause,
    LoopCondition, Parameter, Pattern, ProofBlock, QualifiedPath, Quantifier, RecordInitField,
    RollingBinding, RoutineCapture, SelectArm, ThmOption, TypeDefinition, WhenCase,
};

/// Core AST node types for FOL language
#[derive(Debug, Clone, PartialEq)]
pub enum AstNode {
    // ==== DECLARATIONS ====
    /// Variable declaration: var[options] name: type = value
    VarDecl {
        options: Vec<VarOption>,
        name: String,
        type_hint: Option<FolType>,
        value: Option<Box<AstNode>>,
        /// Syntax node for the binding name, so tooling can locate the local
        /// declaration (the resolver derives the symbol origin from it).
        syntax_id: Option<SyntaxNodeId>,
    },

    /// Destructuring binding declaration: var pattern = value
    DestructureDecl {
        options: Vec<VarOption>,
        is_label: bool,
        pattern: BindingPattern,
        type_hint: Option<FolType>,
        value: Box<AstNode>,
    },

    /// Function declaration: fun[options] name(params): return_type = { body }
    FunDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<FunOption>,
        generics: Vec<Generic>,
        name: String,
        receiver_type: Option<FolType>,
        captures: Vec<RoutineCapture>,
        params: Vec<Parameter>,
        return_type: Option<FolType>,
        error_type: Option<FolType>,
        body: Vec<AstNode>,
        inquiries: Vec<AstNode>,
    },

    /// Procedure declaration: pro[options] name(params): return_type = { body }
    ProDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<FunOption>,
        generics: Vec<Generic>,
        name: String,
        receiver_type: Option<FolType>,
        captures: Vec<RoutineCapture>,
        params: Vec<Parameter>,
        return_type: Option<FolType>,
        error_type: Option<FolType>,
        body: Vec<AstNode>,
        inquiries: Vec<AstNode>,
    },

    /// Assembly routine declaration: asm[options] name(params): return_type = { arch arms / fallback }
    AsmDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<AsmOption>,
        name: String,
        params: Vec<Parameter>,
        return_type: Option<FolType>,
        arms: Vec<AsmTargetArm>,
        fallback: Option<Vec<AstNode>>,
        external_file: Option<String>,
        external_symbol: Option<String>,
    },

    /// Logical declaration: log[options] name(params) = { clause; ... }
    LogDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<FunOption>,
        generics: Vec<Generic>,
        name: String,
        params: Vec<Parameter>,
        clauses: Vec<LogClause>,
    },

    /// Theorem: thm[options] (Receiver)?name(generics)(params): proposition = prf { ... }
    ThmDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<ThmOption>,
        /// `thm (T)law`: the proof of a standard's law for the conforming type `T`.
        receiver_type: Option<FolType>,
        /// `thm (T)S::law`: the standard whose law the receiver theorem proves.
        standard: Option<String>,
        generics: Vec<Generic>,
        name: String,
        params: Vec<Parameter>,
        statement: Box<AstNode>,
        /// `None` for `thm[axm]`, and for a law in a `std` body without a
        /// default proof.
        proof: Option<ProofBlock>,
    },

    /// Type declaration: typ name: definition
    TypeDecl {
        /// The declared NAME's token. A multi-name declaration gives each node
        /// its own, so every type anchors to the name a reader points at.
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<TypeOption>,
        generics: Vec<Generic>,
        contracts: Vec<FolType>,
        explicit_contracts: Vec<FolType>,
        name: String,
        type_def: TypeDefinition,
    },

    /// Use declaration: use[options] name: type = { "path" }
    ///
    /// `import_target` is the canonical quoted import target payload.
    /// `path_segments` is retained temporarily as parser structure while the
    /// rest of the pipeline finishes moving off the old segment-first model.
    UseDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<super::options::UseOption>,
        name: String,
        path_type: FolType,
        import_target: String,
        path_segments: Vec<super::options::UsePathSegment>,
    },

    /// Alias declaration: ali name: target_type
    AliasDecl {
        /// The declared NAME's token, so an alias anchors where a reader points.
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<super::options::TypeOption>,
        name: String,
        target: FolType,
    },

    /// Definition declaration: def name: mod[...] = { body } / def name: blk[...] = { body }
    DefDecl {
        options: Vec<DeclOption>,
        name: String,
        params: Vec<Parameter>,
        def_type: FolType,
        body: Vec<AstNode>,
    },

    /// Segment declaration: seg name: mod[...] = { body }
    SegDecl {
        options: Vec<DeclOption>,
        name: String,
        seg_type: FolType,
        body: Vec<AstNode>,
    },

    /// Standard declaration: std name[generics]: pro|blu|ext = { body }
    StdDecl {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<DeclOption>,
        name: String,
        /// Optional generic parameters like `std Iterator(T): pro = { ... }`.
        /// Empty when the standard is not parameterized.
        generics: Vec<Generic>,
        kind: StandardKind,
        kind_options: Vec<DeclOption>,
        body: Vec<AstNode>,
    },

    Comment {
        kind: CommentKind,
        raw: String,
    },

    Commented {
        leading_comments: Vec<AstNode>,
        node: Box<AstNode>,
        trailing_comments: Vec<AstNode>,
    },

    // ==== EXPRESSIONS ====
    /// Binary operation: (left op right)
    BinaryOp {
        op: BinaryOperator,
        left: Box<AstNode>,
        right: Box<AstNode>,
    },

    /// Unary operation: (op operand)
    UnaryOp {
        op: UnaryOperator,
        operand: Box<AstNode>,
    },

    /// Canonical V3 ownership operation: `[opt, ...]operand`, e.g. `[mov]value`,
    /// `[cpy]point`, `[cln]job`, `[bor]owner`, `[mut, bor]owner`,
    /// `[new, mov]value`, `[weak]shared`, `[upg]weak`, `[fin]value`. The option
    /// list is normalized to the canonical operation enum; long aliases parse to
    /// the same values.
    OwnershipOp {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<crate::ast::options::OwnershipOption>,
        operand: Box<AstNode>,
    },

    /// Function call: function_name(args) or function_name[TypeArgs](args)
    FunctionCall {
        syntax_id: Option<SyntaxNodeId>,
        surface: CallSurface,
        name: String,
        /// Explicit generic type arguments (turbofish-style `name[T, U](...)`).
        /// Empty when the caller relies on argument-driven inference.
        type_args: Vec<FolType>,
        args: Vec<AstNode>,
    },

    /// Qualified function call: a::b::call(args) or a::b::call::[TypeArgs](args)
    QualifiedFunctionCall {
        path: QualifiedPath,
        type_args: Vec<FolType>,
        args: Vec<AstNode>,
    },

    /// Named call argument: name = value
    NamedArgument {
        name: String,
        value: Box<AstNode>,
    },

    /// Call-site unpack argument: ...value
    Unpack {
        value: Box<AstNode>,
    },

    /// Processor pipe stage: async
    AsyncStage,

    /// Processor pipe stage: await
    AwaitStage,

    /// Scoped/detached spawn expression: `[spn]expr` / `[>]expr` (scoped,
    /// exit-joined) or `[spn, det]expr` (detached, not exit-joined).
    Spawn {
        task: Box<AstNode>,
        /// True for `[spn, det]`: the task is detached and not joined at scope
        /// or process exit.
        detached: bool,
    },

    /// General invocation: callee(args)
    Invoke {
        callee: Box<AstNode>,
        args: Vec<AstNode>,
    },

    /// Anonymous function expression: fun (...) : T / E = { ... }
    AnonymousFun {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<FunOption>,
        captures: Vec<RoutineCapture>,
        params: Vec<Parameter>,
        return_type: Option<FolType>,
        error_type: Option<FolType>,
        body: Vec<AstNode>,
        inquiries: Vec<AstNode>,
    },

    /// Anonymous procedure expression: pro (...) : T / E = { ... }
    AnonymousPro {
        syntax_id: Option<SyntaxNodeId>,
        options: Vec<FunOption>,
        captures: Vec<RoutineCapture>,
        params: Vec<Parameter>,
        return_type: Option<FolType>,
        error_type: Option<FolType>,
        body: Vec<AstNode>,
        inquiries: Vec<AstNode>,
    },

    /// Method call: object.method(args)
    MethodCall {
        syntax_id: Option<SyntaxNodeId>,
        object: Box<AstNode>,
        method: String,
        args: Vec<AstNode>,
    },

    /// Postfix template access: object$
    TemplateCall {
        object: Box<AstNode>,
        template: String,
    },

    /// Array/Container access: container[index]
    IndexAccess {
        container: Box<AstNode>,
        index: Box<AstNode>,
    },

    /// Channel endpoint access: channel[tx] / channel[rx]
    ChannelAccess {
        channel: Box<AstNode>,
        endpoint: ChannelEndpoint,
    },

    /// Slice access: container[start:end] / container[start::end]
    SliceAccess {
        container: Box<AstNode>,
        start: Option<Box<AstNode>>,
        end: Option<Box<AstNode>>,
        reverse: bool,
    },

    /// Pattern access: container[a, b, ...]
    PatternAccess {
        container: Box<AstNode>,
        patterns: Vec<AstNode>,
    },

    /// Quantified proposition: `all x, y: T, P` / `exi x: T, P`.
    Quantified {
        syntax_id: Option<SyntaxNodeId>,
        quantifier: Quantifier,
        /// One entry per bound name, each carrying its group's type.
        binders: Vec<Parameter>,
        body: Box<AstNode>,
    },

    /// Propositional connective: `P -> Q` / `P <-> Q`.
    Connective {
        op: Connective,
        left: Box<AstNode>,
        right: Box<AstNode>,
    },

    /// `_` as a call argument: an anonymous goal argument inside a clause, or
    /// an output column of a relation query.
    Wildcard {
        syntax_id: Option<SyntaxNodeId>,
    },

    /// Constructor pattern of a ghost-mode `is` arm.
    Pattern(Pattern),

    /// Field access: object.field
    FieldAccess {
        object: Box<AstNode>,
        field: String,
    },

    /// Identifier reference
    Identifier {
        syntax_id: Option<SyntaxNodeId>,
        name: String,
    },

    /// Qualified identifier reference
    QualifiedIdentifier {
        path: QualifiedPath,
    },

    /// Literal values
    Literal(Literal),

    /// Container literal: { elem1, elem2, ... }
    ContainerLiteral {
        container_type: ContainerType,
        elements: Vec<AstNode>,
    },

    /// Record/object initializer: { field = value, ... }
    RecordInit {
        syntax_id: Option<SyntaxNodeId>,
        fields: Vec<RecordInitField>,
    },

    /// Rolling/list-comprehension expression: { expr for x in iterable if cond }
    Rolling {
        expr: Box<AstNode>,
        bindings: Vec<RollingBinding>,
        condition: Option<Box<AstNode>>,
    },

    /// Range expression: {start..end}
    Range {
        start: Option<Box<AstNode>>,
        end: Option<Box<AstNode>>,
        inclusive: bool,
    },

    // ==== STATEMENTS ====
    /// Assignment: target = value
    Assignment {
        target: Box<AstNode>,
        value: Box<AstNode>,
    },

    /// Label declaration: lab name: type = value
    LabDecl {
        options: Vec<VarOption>,
        name: String,
        type_hint: Option<FolType>,
        value: Option<Box<AstNode>>,
        /// Syntax node for the binding name (see `VarDecl::syntax_id`).
        syntax_id: Option<SyntaxNodeId>,
    },

    /// Error-binding fallback handler on the right side of `||`: `on(err) { ... }`
    PipeOrHandler {
        syntax_id: Option<SyntaxNodeId>,
        binding: String,
        binding_syntax_id: Option<SyntaxNodeId>,
        body: Vec<AstNode>,
    },

    /// When statement (FOL's if/match): when(expr) { case(condition){} * {} }
    When {
        expr: Box<AstNode>,
        cases: Vec<WhenCase>,
        default: Option<Vec<AstNode>>,
    },

    /// Loop statement: loop(condition) { body }
    Loop {
        /// Syntax node for the loop keyword. Scope-owning nodes keep an
        /// explicit anchor so later compiler stages can recover this exact
        /// loop's lexical body scope without guessing among sibling loops.
        syntax_id: Option<SyntaxNodeId>,
        condition: Box<LoopCondition>,
        body: Vec<AstNode>,
        /// `loop[dec = measure]`: a proof-only termination measure.
        decreases: Option<Box<AstNode>>,
        /// `loop[inv = prop]`: proof-only loop invariants.
        invariants: Vec<AstNode>,
    },

    /// Multi-arm channel select statement.
    Select {
        /// Syntax node for the `select` keyword so capability diagnostics can
        /// be attached even when the statement only contains an empty default arm.
        syntax_id: Option<SyntaxNodeId>,
        arms: Vec<SelectArm>,
        default: Option<Vec<AstNode>>,
    },

    /// Return statement: return value
    Return {
        /// Syntax node for the `return` keyword, so diagnostics about the
        /// returned value can be located even when the value itself carries no
        /// syntax node (a bare literal, for instance).
        syntax_id: Option<SyntaxNodeId>,
        value: Option<Box<AstNode>>,
    },

    /// Break statement
    Break,

    /// Yield statement: yield value
    Yield {
        value: Box<AstNode>,
    },

    /// Deferred statement: dfr[captures] { body }
    Dfr {
        syntax_id: Option<SyntaxNodeId>,
        captures: Vec<RoutineCapture>,
        body: Vec<AstNode>,
    },

    /// Error-only deferred statement: edf[captures] { body }
    Edf {
        syntax_id: Option<SyntaxNodeId>,
        captures: Vec<RoutineCapture>,
        body: Vec<AstNode>,
    },

    /// Block: { statements }
    Block {
        syntax_id: Option<SyntaxNodeId>,
        statements: Vec<AstNode>,
    },

    /// Inquiry clause attached to a routine
    Inquiry {
        target: InquiryTarget,
        body: Vec<AstNode>,
    },

    /// Program root.
    ///
    /// The `declarations` list is intentionally source-ordered and mixed: it may
    /// contain declarations, executable root nodes, and retained standalone comment
    /// nodes accepted at file scope.
    Program {
        declarations: Vec<AstNode>,
    },
}

impl AstNode {
    /// Whether this is `{}`, with nothing but comments between the braces.
    pub fn is_empty_block(&self) -> bool {
        matches!(self, AstNode::Block { statements, .. }
            if statements.iter().all(|node| matches!(node, AstNode::Comment { .. })))
    }

    /// The literal `{}`.
    pub fn empty_literal() -> Self {
        AstNode::ContainerLiteral {
            container_type: ContainerType::Array,
            elements: Vec::new(),
        }
    }

    pub fn declaration_visibility(&self) -> Option<ParsedDeclVisibility> {
        match self {
            AstNode::VarDecl { options, .. }
            | AstNode::LabDecl { options, .. }
            | AstNode::DestructureDecl { options, .. } => Some(var_decl_visibility(options)),
            AstNode::FunDecl { options, .. }
            | AstNode::ProDecl { options, .. }
            | AstNode::LogDecl { options, .. } => Some(fun_decl_visibility(options)),
            AstNode::AsmDecl { options, .. } => Some(asm_decl_visibility(options)),
            AstNode::TypeDecl { options, .. } => Some(type_decl_visibility(options)),
            AstNode::UseDecl { options, .. } => Some(use_decl_visibility(options)),
            AstNode::DefDecl { options, .. }
            | AstNode::SegDecl { options, .. }
            | AstNode::StdDecl { options, .. } => Some(decl_visibility(options)),
            AstNode::AliasDecl { options, .. } => Some(type_decl_visibility(options)),
            AstNode::ThmDecl { options, .. } => Some(thm_decl_visibility(options)),
            AstNode::Commented { node, .. } => node.declaration_visibility(),
            _ => None,
        }
    }

    /// Whether this declaration is proof-only: a `thm`, or a `typ`, `fun`, or
    /// `log` marked `[gho]`. Such declarations never reach exec typechecking
    /// or lowering.
    pub fn is_erased_declaration(&self) -> bool {
        match self {
            AstNode::ThmDecl { .. } => true,
            AstNode::FunDecl { options, .. } | AstNode::LogDecl { options, .. } => {
                fun_options_are_ghost(options)
            }
            AstNode::TypeDecl { options, .. } => options
                .iter()
                .any(|option| matches!(option, TypeOption::Ghost)),
            AstNode::Commented { node, .. } => node.is_erased_declaration(),
            _ => false,
        }
    }

    /// What a routine promises in its options.
    pub fn promises(&self) -> std::collections::BTreeSet<Promise> {
        match self {
            AstNode::FunDecl { options, .. }
            | AstNode::ProDecl { options, .. }
            | AstNode::AnonymousFun { options, .. }
            | AstNode::AnonymousPro { options, .. } => options
                .iter()
                .filter_map(|option| match option {
                    FunOption::Promise(promise) => Some(*promise),
                    _ => None,
                })
                .collect(),
            AstNode::AsmDecl { options, .. } => options
                .iter()
                .filter_map(|option| match option {
                    AsmOption::Promise(promise) => Some(*promise),
                    _ => None,
                })
                .collect(),
            AstNode::Commented { node, .. } => node.promises(),
            _ => Default::default(),
        }
    }

    pub fn declaration_scope(&self, package: &str, namespace: &str) -> Option<ParsedDeclScope> {
        let visibility = self.declaration_visibility()?;
        if visibility == ParsedDeclVisibility::Hidden {
            Some(ParsedDeclScope::File)
        } else if namespace == package {
            Some(ParsedDeclScope::Package)
        } else {
            Some(ParsedDeclScope::Namespace)
        }
    }

    pub fn syntax_id(&self) -> Option<SyntaxNodeId> {
        match self {
            AstNode::VarDecl { syntax_id, .. }
            | AstNode::LabDecl { syntax_id, .. }
            | AstNode::FunDecl { syntax_id, .. }
            | AstNode::ProDecl { syntax_id, .. }
            | AstNode::AsmDecl { syntax_id, .. }
            | AstNode::LogDecl { syntax_id, .. }
            | AstNode::UseDecl { syntax_id, .. }
            | AstNode::Identifier { syntax_id, .. }
            | AstNode::FunctionCall { syntax_id, .. }
            | AstNode::MethodCall { syntax_id, .. }
            | AstNode::RecordInit { syntax_id, .. }
            | AstNode::Dfr { syntax_id, .. }
            | AstNode::Edf { syntax_id, .. }
            | AstNode::Loop { syntax_id, .. }
            | AstNode::Select { syntax_id, .. }
            | AstNode::OwnershipOp { syntax_id, .. }
            | AstNode::Return { syntax_id, .. }
            | AstNode::StdDecl { syntax_id, .. }
            | AstNode::TypeDecl { syntax_id, .. }
            | AstNode::AliasDecl { syntax_id, .. }
            | AstNode::ThmDecl { syntax_id, .. }
            | AstNode::Quantified { syntax_id, .. }
            | AstNode::Wildcard { syntax_id }
            | AstNode::Block { syntax_id, .. } => *syntax_id,
            AstNode::DestructureDecl { pattern, .. } => pattern.syntax_id(),
            AstNode::Commented { node, .. } => node.syntax_id(),
            _ => None,
        }
    }

    /// Whether a `break` at or below this node leaves the loop around it.
    /// Nested loops and routines keep their own.
    pub fn breaks_loop(&self) -> bool {
        match self {
            AstNode::Break => true,
            AstNode::Loop { .. }
            | AstNode::FunDecl { .. }
            | AstNode::ProDecl { .. }
            | AstNode::AsmDecl { .. }
            | AstNode::LogDecl { .. }
            | AstNode::ThmDecl { .. }
            | AstNode::AnonymousFun { .. }
            | AstNode::AnonymousPro { .. } => false,
            _ => {
                let mut found = false;
                self.for_each_child(&mut |child| found = found || child.breaks_loop());
                found
            }
        }
    }

    /// Return the direct body nodes for routine-like AST nodes.
    pub fn routine_body(&self) -> Option<&[AstNode]> {
        match self {
            AstNode::FunDecl { body, .. }
            | AstNode::ProDecl { body, .. }
            | AstNode::AnonymousFun { body, .. }
            | AstNode::AnonymousPro { body, .. } => Some(body.as_slice()),
            AstNode::Commented { node, .. } => node.routine_body(),
            _ => None,
        }
    }

    /// Return a parser-local syntactic type hint when one is obvious from this node alone.
    ///
    /// This is not semantic analysis and must not be treated as an authoritative type.
    pub fn syntactic_type_hint(&self) -> Option<FolType> {
        match self {
            AstNode::Literal(Literal::Integer(_)) => Some(FolType::Int {
                size: None,
                signed: true,
            }),
            AstNode::Literal(Literal::Float(_)) => Some(FolType::Float { size: None }),
            AstNode::Literal(Literal::String(_)) => Some(FolType::Named {
                syntax_id: None,
                name: "str".to_string(),
            }),
            AstNode::Literal(Literal::Character(_)) => Some(FolType::Char {
                encoding: CharEncoding::Utf8,
            }),
            AstNode::Literal(Literal::Boolean(_)) => Some(FolType::Bool),
            AstNode::Literal(Literal::Nil) => Some(FolType::None),

            AstNode::VarDecl { type_hint, .. }
            | AstNode::LabDecl { type_hint, .. }
            | AstNode::DestructureDecl { type_hint, .. } => type_hint.clone(),
            AstNode::FunDecl { return_type, .. } => return_type.clone(),
            AstNode::ProDecl { return_type, .. } => return_type.clone(),
            AstNode::AsmDecl { return_type, .. } => return_type.clone(),
            AstNode::LogDecl { .. } | AstNode::ThmDecl { .. } => None,
            AstNode::DefDecl { def_type, .. } => Some(def_type.clone()),
            AstNode::SegDecl { seg_type, .. } => Some(seg_type.clone()),
            AstNode::StdDecl { .. } => None,
            AstNode::Comment { .. } => None,
            AstNode::Commented { node, .. } => node.syntactic_type_hint(),

            AstNode::BinaryOp { op, left, right } => match op {
                BinaryOperator::Add
                | BinaryOperator::Sub
                | BinaryOperator::Mul
                | BinaryOperator::Div
                | BinaryOperator::Mod
                | BinaryOperator::Pow => left
                    .syntactic_type_hint()
                    .or_else(|| right.syntactic_type_hint()),
                BinaryOperator::Eq
                | BinaryOperator::Ne
                | BinaryOperator::Lt
                | BinaryOperator::Le
                | BinaryOperator::Gt
                | BinaryOperator::Ge
                | BinaryOperator::In
                | BinaryOperator::Has
                | BinaryOperator::Is => Some(FolType::Bool),
                BinaryOperator::And | BinaryOperator::Or | BinaryOperator::Xor => {
                    Some(FolType::Bool)
                }
                _ => None,
            },

            AstNode::UnaryOp { op, operand } => match op {
                UnaryOperator::Neg => operand.syntactic_type_hint(),
                UnaryOperator::Not => Some(FolType::Bool),
                UnaryOperator::Ref => operand.syntactic_type_hint().map(|t| FolType::Pointer {
                    qualifier: crate::ast::PointerQualifier::Unique,
                    target: Box::new(t),
                }),
                UnaryOperator::Deref => {
                    if let Some(FolType::Pointer { target, .. }) = operand.syntactic_type_hint() {
                        Some(*target)
                    } else {
                        None
                    }
                }
                UnaryOperator::GiveBack => None,
                UnaryOperator::Unwrap => {
                    if let Some(FolType::Optional { inner }) = operand.syntactic_type_hint() {
                        Some(*inner)
                    } else {
                        operand.syntactic_type_hint()
                    }
                }
            },
            AstNode::OwnershipOp {
                options, operand, ..
            } => {
                let inner = operand.syntactic_type_hint();
                if options.contains(&crate::ast::options::OwnershipOption::New) {
                    inner.map(|t| FolType::Owned { inner: Box::new(t) })
                } else {
                    // Move/copy/clone/finalize keep the operand's apparent type;
                    // borrow/weak/upgrade have no simple syntactic hint.
                    inner
                }
            }
            AstNode::Invoke { callee, .. } => {
                if let Some(FolType::Function { return_type, .. }) = callee.syntactic_type_hint() {
                    Some(*return_type)
                } else {
                    None
                }
            }
            AstNode::NamedArgument { value, .. } => value.syntactic_type_hint(),
            AstNode::Unpack { value } => value.syntactic_type_hint(),
            AstNode::AsyncStage | AstNode::AwaitStage => None,
            AstNode::Spawn { task, .. } => task.syntactic_type_hint(),
            AstNode::AnonymousFun {
                params,
                return_type,
                error_type,
                ..
            } => Some(FolType::Function {
                params: params
                    .iter()
                    .map(|param| {
                        if param.is_borrowable {
                            FolType::Borrowed {
                                inner: Box::new(param.param_type.clone()),
                                lifetime: None,
                                mutable: param.is_mutable_borrow,
                            }
                        } else {
                            param.param_type.clone()
                        }
                    })
                    .collect(),
                return_type: Box::new(return_type.clone().unwrap_or(FolType::Any)),
                error_type: error_type.clone().map(Box::new),
                env_lifetime: None,
                procedure: false,
            }),
            AstNode::AnonymousPro {
                params,
                return_type,
                error_type,
                ..
            } => Some(FolType::Function {
                params: params
                    .iter()
                    .map(|param| {
                        if param.is_borrowable {
                            FolType::Borrowed {
                                inner: Box::new(param.param_type.clone()),
                                lifetime: None,
                                mutable: param.is_mutable_borrow,
                            }
                        } else {
                            param.param_type.clone()
                        }
                    })
                    .collect(),
                return_type: Box::new(return_type.clone().unwrap_or(FolType::Any)),
                error_type: error_type.clone().map(Box::new),
                env_lifetime: None,
                procedure: true,
            }),
            AstNode::Inquiry { .. } => None,
            AstNode::Quantified { .. } | AstNode::Connective { .. } => None,
            AstNode::Wildcard { .. } | AstNode::Pattern(_) => None,
            AstNode::Dfr { .. } | AstNode::Edf { .. } => None,
            AstNode::RecordInit { .. } => None,
            AstNode::TemplateCall { .. } => None,

            _ => None,
        }
    }

    /// Get all child nodes for tree traversal
    pub fn children(&self) -> Vec<&AstNode> {
        match self {
            AstNode::VarDecl { value, .. } | AstNode::LabDecl { value, .. } => {
                value.as_ref().map(|v| vec![v.as_ref()]).unwrap_or_default()
            }
            AstNode::DestructureDecl { value, .. } => vec![value.as_ref()],
            AstNode::FunDecl {
                body, inquiries, ..
            }
            | AstNode::ProDecl {
                body, inquiries, ..
            } => {
                let mut children: Vec<&AstNode> = body.iter().collect();
                children.extend(inquiries.iter());
                children
            }
            AstNode::LogDecl { clauses, .. } => clauses.iter().map(|clause| &clause.body).collect(),
            AstNode::AsmDecl { fallback, .. } => fallback
                .as_ref()
                .map(|b| b.iter().collect())
                .unwrap_or_default(),
            AstNode::ThmDecl {
                statement, proof, ..
            } => {
                let mut children = vec![statement.as_ref()];
                if let Some(proof) = proof {
                    collect_tactic_args(&proof.tactics, &mut children);
                }
                children
            }
            AstNode::Quantified { body, .. } => vec![body.as_ref()],
            AstNode::Connective { left, right, .. } => vec![left.as_ref(), right.as_ref()],
            AstNode::DefDecl { body, .. }
            | AstNode::SegDecl { body, .. }
            | AstNode::StdDecl { body, .. } => body.iter().collect(),
            AstNode::Inquiry { body, .. } => body.iter().collect(),
            AstNode::BinaryOp { left, right, .. } => {
                vec![left.as_ref(), right.as_ref()]
            }
            AstNode::UnaryOp { operand, .. } => {
                vec![operand.as_ref()]
            }
            AstNode::OwnershipOp { operand, .. } => {
                vec![operand.as_ref()]
            }
            AstNode::NamedArgument { value, .. } => {
                vec![value.as_ref()]
            }
            AstNode::Unpack { value } => {
                vec![value.as_ref()]
            }
            AstNode::AsyncStage | AstNode::AwaitStage => vec![],
            AstNode::Spawn { task, .. } => vec![task.as_ref()],
            AstNode::FunctionCall { args, .. } | AstNode::QualifiedFunctionCall { args, .. } => {
                args.iter().collect()
            }
            AstNode::MethodCall { object, args, .. } => {
                let mut children = vec![object.as_ref()];
                children.extend(args.iter());
                children
            }
            AstNode::Invoke { callee, args } => {
                let mut children = vec![callee.as_ref()];
                children.extend(args.iter());
                children
            }
            AstNode::TemplateCall { object, .. } => vec![object.as_ref()],
            AstNode::AnonymousFun {
                body, inquiries, ..
            }
            | AstNode::AnonymousPro {
                body, inquiries, ..
            } => {
                let mut children: Vec<&AstNode> = body.iter().collect();
                children.extend(inquiries.iter());
                children
            }
            AstNode::Assignment { target, value } => {
                vec![target.as_ref(), value.as_ref()]
            }
            AstNode::PipeOrHandler { body, .. } => body.iter().collect(),
            AstNode::When {
                expr,
                cases,
                default,
            } => {
                let mut children = vec![expr.as_ref()];
                for case in cases {
                    match case {
                        WhenCase::Case { condition, body }
                        | WhenCase::Is {
                            value: condition,
                            body,
                        }
                        | WhenCase::In {
                            range: condition,
                            body,
                        }
                        | WhenCase::Has {
                            member: condition,
                            body,
                        }
                        | WhenCase::On {
                            channel: condition,
                            body,
                        } => {
                            children.push(condition);
                            children.extend(body.iter());
                        }
                        WhenCase::Of { body, .. } => {
                            children.extend(body.iter());
                        }
                    }
                }
                if let Some(default_body) = default {
                    children.extend(default_body.iter());
                }
                children
            }
            AstNode::Loop {
                condition, body, ..
            } => {
                let mut children: Vec<&AstNode> = body.iter().collect();
                match condition.as_ref() {
                    LoopCondition::Condition(cond) => children.push(cond.as_ref()),
                    LoopCondition::Iteration {
                        iterable,
                        condition: iter_cond,
                        ..
                    } => {
                        children.push(iterable.as_ref());
                        if let Some(cond) = iter_cond {
                            children.push(cond.as_ref());
                        }
                    }
                }
                children
            }
            AstNode::Select { arms, default, .. } => {
                let mut children = Vec::new();
                for arm in arms {
                    children.push(&arm.channel);
                    children.extend(arm.body.iter());
                }
                if let Some(default) = default {
                    children.extend(default.iter());
                }
                children
            }
            AstNode::Block { statements, .. } => statements.iter().collect(),
            AstNode::Program { declarations } => declarations.iter().collect(),
            AstNode::Comment { .. } => vec![],
            AstNode::Commented {
                leading_comments,
                node,
                trailing_comments,
            } => {
                let mut children: Vec<&AstNode> = leading_comments.iter().collect();
                children.push(node.as_ref());
                children.extend(trailing_comments.iter());
                children
            }
            AstNode::ContainerLiteral { elements, .. } => elements.iter().collect(),
            AstNode::RecordInit { fields, .. } => fields.iter().map(|field| &field.value).collect(),
            AstNode::Rolling {
                expr,
                bindings,
                condition,
            } => {
                let mut children = vec![expr.as_ref()];
                children.extend(bindings.iter().map(|binding| &binding.iterable));
                if let Some(cond) = condition {
                    children.push(cond.as_ref());
                }
                children
            }
            AstNode::IndexAccess { container, index } => {
                vec![container.as_ref(), index.as_ref()]
            }
            AstNode::ChannelAccess { channel, .. } => vec![channel.as_ref()],
            AstNode::SliceAccess {
                container,
                start,
                end,
                ..
            } => {
                let mut children = vec![container.as_ref()];
                if let Some(start) = start {
                    children.push(start.as_ref());
                }
                if let Some(end) = end {
                    children.push(end.as_ref());
                }
                children
            }
            AstNode::PatternAccess {
                container,
                patterns,
            } => {
                let mut children = vec![container.as_ref()];
                children.extend(patterns.iter());
                children
            }
            AstNode::FieldAccess { object, .. } => {
                vec![object.as_ref()]
            }
            AstNode::Return { value, .. } => {
                value.as_ref().map(|v| vec![v.as_ref()]).unwrap_or_default()
            }
            AstNode::Yield { value } => {
                vec![value.as_ref()]
            }
            AstNode::Dfr { body, .. } | AstNode::Edf { body, .. } => body.iter().collect(),
            AstNode::Range { start, end, .. } => {
                let mut children = Vec::new();
                if let Some(s) = start {
                    children.push(s.as_ref());
                }
                if let Some(e) = end {
                    children.push(e.as_ref());
                }
                children
            }
            // Listed, not wildcarded: a new variant must decide here whether
            // it has children, or every `children()` walk silently skips it.
            // A type declaration's members are declarations with frames of
            // their own; walkers that need them read the definition directly.
            AstNode::TypeDecl { .. }
            | AstNode::UseDecl { .. }
            | AstNode::AliasDecl { .. }
            | AstNode::Identifier { .. }
            | AstNode::QualifiedIdentifier { .. }
            | AstNode::Literal(_)
            | AstNode::Wildcard { .. }
            | AstNode::Pattern(_)
            | AstNode::Break => vec![],
        }
    }

    /// Visit all direct child nodes without allocating a temporary `Vec`.
    pub fn for_each_child<'a, F: FnMut(&'a AstNode)>(&'a self, f: &mut F) {
        match self {
            AstNode::VarDecl { value, .. } | AstNode::LabDecl { value, .. } => {
                if let Some(v) = value.as_deref() {
                    f(v);
                }
            }
            AstNode::DestructureDecl { value, .. } => f(value.as_ref()),
            AstNode::FunDecl {
                body, inquiries, ..
            }
            | AstNode::ProDecl {
                body, inquiries, ..
            }
            | AstNode::AnonymousFun {
                body, inquiries, ..
            }
            | AstNode::AnonymousPro {
                body, inquiries, ..
            } => {
                for node in body {
                    f(node);
                }
                for node in inquiries {
                    f(node);
                }
            }
            AstNode::LogDecl { clauses, .. } => {
                for clause in clauses {
                    f(&clause.body);
                }
            }
            AstNode::AsmDecl { fallback, .. } => {
                if let Some(body) = fallback {
                    for node in body {
                        f(node);
                    }
                }
            }
            AstNode::ThmDecl {
                statement, proof, ..
            } => {
                f(statement.as_ref());
                if let Some(proof) = proof {
                    visit_tactic_args(&proof.tactics, f);
                }
            }
            AstNode::Quantified { body, .. } => f(body.as_ref()),
            AstNode::Connective { left, right, .. } | AstNode::BinaryOp { left, right, .. } => {
                f(left.as_ref());
                f(right.as_ref());
            }
            AstNode::DefDecl { body, .. }
            | AstNode::SegDecl { body, .. }
            | AstNode::StdDecl { body, .. }
            | AstNode::Inquiry { body, .. }
            | AstNode::PipeOrHandler { body, .. }
            | AstNode::Dfr { body, .. }
            | AstNode::Edf { body, .. } => {
                for node in body {
                    f(node);
                }
            }
            AstNode::UnaryOp { operand, .. } | AstNode::OwnershipOp { operand, .. } => {
                f(operand.as_ref());
            }
            AstNode::NamedArgument { value, .. }
            | AstNode::Unpack { value }
            | AstNode::Yield { value } => f(value.as_ref()),
            AstNode::Spawn { task, .. } => f(task.as_ref()),
            AstNode::FunctionCall { args, .. } | AstNode::QualifiedFunctionCall { args, .. } => {
                for arg in args {
                    f(arg);
                }
            }
            AstNode::MethodCall { object, args, .. } => {
                f(object.as_ref());
                for arg in args {
                    f(arg);
                }
            }
            AstNode::Invoke { callee, args } => {
                f(callee.as_ref());
                for arg in args {
                    f(arg);
                }
            }
            AstNode::TemplateCall { object, .. } | AstNode::FieldAccess { object, .. } => {
                f(object.as_ref());
            }
            AstNode::Assignment { target, value } => {
                f(target.as_ref());
                f(value.as_ref());
            }
            AstNode::When {
                expr,
                cases,
                default,
            } => {
                f(expr.as_ref());
                for case in cases {
                    match case {
                        WhenCase::Case { condition, body }
                        | WhenCase::Is {
                            value: condition,
                            body,
                        }
                        | WhenCase::In {
                            range: condition,
                            body,
                        }
                        | WhenCase::Has {
                            member: condition,
                            body,
                        }
                        | WhenCase::On {
                            channel: condition,
                            body,
                        } => {
                            f(condition);
                            for node in body {
                                f(node);
                            }
                        }
                        WhenCase::Of { body, .. } => {
                            for node in body {
                                f(node);
                            }
                        }
                    }
                }
                if let Some(default_body) = default {
                    for node in default_body {
                        f(node);
                    }
                }
            }
            AstNode::Loop {
                condition, body, ..
            } => {
                for node in body {
                    f(node);
                }
                match condition.as_ref() {
                    LoopCondition::Condition(cond) => f(cond.as_ref()),
                    LoopCondition::Iteration {
                        iterable,
                        condition: iter_cond,
                        ..
                    } => {
                        f(iterable.as_ref());
                        if let Some(cond) = iter_cond {
                            f(cond.as_ref());
                        }
                    }
                }
            }
            AstNode::Select { arms, default, .. } => {
                for arm in arms {
                    f(&arm.channel);
                    for node in &arm.body {
                        f(node);
                    }
                }
                if let Some(default_body) = default {
                    for node in default_body {
                        f(node);
                    }
                }
            }
            AstNode::Block { statements, .. } => {
                for node in statements {
                    f(node);
                }
            }
            AstNode::Program { declarations } => {
                for node in declarations {
                    f(node);
                }
            }
            AstNode::Commented {
                leading_comments,
                node,
                trailing_comments,
            } => {
                for c in leading_comments {
                    f(c);
                }
                f(node.as_ref());
                for c in trailing_comments {
                    f(c);
                }
            }
            AstNode::ContainerLiteral { elements, .. } => {
                for elem in elements {
                    f(elem);
                }
            }
            AstNode::RecordInit { fields, .. } => {
                for field in fields {
                    f(&field.value);
                }
            }
            AstNode::Rolling {
                expr,
                bindings,
                condition,
            } => {
                f(expr.as_ref());
                for binding in bindings {
                    f(&binding.iterable);
                }
                if let Some(cond) = condition {
                    f(cond.as_ref());
                }
            }
            AstNode::IndexAccess { container, index } => {
                f(container.as_ref());
                f(index.as_ref());
            }
            AstNode::ChannelAccess { channel, .. } => f(channel.as_ref()),
            AstNode::SliceAccess {
                container,
                start,
                end,
                ..
            } => {
                f(container.as_ref());
                if let Some(start) = start {
                    f(start.as_ref());
                }
                if let Some(end) = end {
                    f(end.as_ref());
                }
            }
            AstNode::PatternAccess {
                container,
                patterns,
            } => {
                f(container.as_ref());
                for pattern in patterns {
                    f(pattern);
                }
            }
            AstNode::Return { value, .. } => {
                if let Some(v) = value.as_deref() {
                    f(v);
                }
            }
            AstNode::Range { start, end, .. } => {
                if let Some(s) = start {
                    f(s.as_ref());
                }
                if let Some(e) = end {
                    f(e.as_ref());
                }
            }
            AstNode::AsyncStage
            | AstNode::AwaitStage
            | AstNode::Comment { .. }
            | AstNode::TypeDecl { .. }
            | AstNode::UseDecl { .. }
            | AstNode::AliasDecl { .. }
            | AstNode::Identifier { .. }
            | AstNode::QualifiedIdentifier { .. }
            | AstNode::Literal(_)
            | AstNode::Wildcard { .. }
            | AstNode::Pattern(_)
            | AstNode::Break => {}
        }
    }

    /// The first `SyntaxNodeId` on the way down through the first children.
    pub fn first_syntax_id(&self) -> Option<SyntaxNodeId> {
        self.syntax_id().or_else(|| {
            self.children()
                .into_iter()
                .find_map(AstNode::first_syntax_id)
        })
    }

    /// Return the minimum `SyntaxNodeId` in this subtree without heap allocations.
    pub fn min_syntax_id(&self) -> Option<SyntaxNodeId> {
        fn walk(node: &AstNode, best: &mut Option<SyntaxNodeId>) {
            if let Some(id) = node.syntax_id() {
                *best = Some(match *best {
                    Some(prev) if prev <= id => prev,
                    _ => id,
                });
            }
            node.for_each_child(&mut |child| walk(child, best));
        }
        let mut best = None;
        walk(self, &mut best);
        best
    }

    /// Accept a visitor for the visitor pattern
    pub fn accept<V: super::visitor::AstVisitor>(&self, visitor: &mut V) {
        visitor.visit(self);
    }
}

fn thm_decl_visibility(options: &[ThmOption]) -> ParsedDeclVisibility {
    if options.contains(&ThmOption::Hidden) {
        ParsedDeclVisibility::Hidden
    } else if options.contains(&ThmOption::Export) {
        ParsedDeclVisibility::Exported
    } else {
        ParsedDeclVisibility::Normal
    }
}

fn collect_tactic_args<'a>(tactics: &'a [super::types::Tactic], out: &mut Vec<&'a AstNode>) {
    visit_tactic_args(tactics, &mut |node| out.push(node));
}

fn visit_tactic_args<'a, F: FnMut(&'a AstNode)>(tactics: &'a [super::types::Tactic], f: &mut F) {
    for tactic in tactics {
        for arg in &tactic.args {
            for node in arg.nodes() {
                f(node);
            }
        }
        for option in &tactic.options {
            if let Some(value) = option.value.as_ref() {
                f(value);
            }
        }
        for arm in &tactic.arms {
            visit_tactic_args(&arm.body, f);
        }
    }
}
