//! Routine purity.
//!
//! A `fun` and a `log` compute a value from their arguments and change nothing
//! outside themselves; only a `pro` performs effects. The effect set is:
//!
//! - an effectful intrinsic (`fol_intrinsics::intrinsic_effect`): terminal,
//!   clock, sleep, environment, process, signals, filesystem, network,
//!   randomness, atomics, the last host error, and the call stack;
//! - a call to a `pro` or to a C import, directly, qualified, or as a method,
//!   and a call through a `{pro ...}` routine value;
//! - spawn (`[spn]`, `[>]`), `| async`, and `| await`;
//! - channels: endpoint access (`c[tx]`, `c[rx]`), a send through a sender
//!   value, and `select`;
//! - mutexes: `.lock()` and `.unlock()`;
//! - pointers: construction (`[ref]`), `[weak]`, `[upg]`, and write-through
//!   (`[drf]p = v`);
//! - writes to a global binding: assignment, a mutating container method, or
//!   a `[mut, bor]` loan of it.
//!
//! A `{fun ...}` routine value is pure, so calling one is not an effect; the
//! typechecker keeps `pro` values out of `{fun ...}` slots.

use crate::{CheckedType, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_intrinsics::{intrinsic_by_id, intrinsic_effect};
use fol_parser::ast::{
    AstNode, BinaryOperator, ChannelEndpoint, OwnershipOption, ParsedSourceUnitKind, SyntaxNodeId,
    SyntaxOrigin, UnaryOperator,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, ScopeKind, SymbolId, SymbolKind};

/// Built-in container methods that change their receiver.
const MUTATING_METHODS: &[&str] = &[
    "push",
    "pop",
    "insert_at",
    "remove_at",
    "clear",
    "truncate",
    "sort",
    "swap",
    "reserve",
    "insert",
    "remove",
];

/// The pure routine whose body is being walked.
struct Frame {
    label: String,
    kind: PureKind,
    origin: Option<SyntaxOrigin>,
    effect: Option<(String, Option<SyntaxOrigin>)>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PureKind {
    Fun,
    Log,
}

struct Walker<'a> {
    typed: &'a TypedProgram,
    resolved: &'a ResolvedProgram,
    frames: Vec<Frame>,
    errors: Vec<TypecheckError>,
}

/// Check every `fun` and `log` body in the program, one error per offender.
pub(crate) fn validate_routine_purity(typed: &TypedProgram) -> Vec<TypecheckError> {
    let resolved = typed.resolved();
    let units = resolved.syntax().source_units.iter();
    let units = units
        .filter(|unit| unit.kind != ParsedSourceUnitKind::Build)
        .collect();
    let errors = fol_stack::map_parallel(units, |unit| {
        let mut walker = Walker {
            typed,
            resolved,
            frames: Vec::new(),
            errors: Vec::new(),
        };
        for item in &unit.items {
            walker.scan(&item.node, None);
        }
        walker.errors
    });
    errors.into_iter().flatten().collect()
}

/// The syntax id that stands for an invoked callee: its own, or its first
/// descendant's. Typecheck records `{pro ...}` invocations under it.
pub(crate) fn callee_anchor(node: &AstNode) -> Option<SyntaxNodeId> {
    own_syntax_id(node).or_else(|| node.children().into_iter().find_map(callee_anchor))
}

impl Walker<'_> {
    fn scan(&mut self, node: &AstNode, frame: Option<usize>) {
        if node.is_erased_declaration() {
            return;
        }
        match node {
            AstNode::FunDecl { name, .. } => {
                self.scan_routine(node, Some((format!("the 'fun' '{name}'"), PureKind::Fun)))
            }
            AstNode::LogDecl { name, .. } => {
                self.scan_routine(node, Some((format!("the 'log' '{name}'"), PureKind::Log)))
            }
            AstNode::AnonymousFun { .. } => self.scan_routine(
                node,
                Some(("this anonymous 'fun'".to_string(), PureKind::Fun)),
            ),
            AstNode::ProDecl { .. } | AstNode::AnonymousPro { .. } => self.scan_routine(node, None),
            AstNode::AsmDecl { .. } => {}
            AstNode::Spawn { .. } => {
                self.note(frame, node, "spawns a task".to_string());
                self.scan_children(node, frame);
            }
            AstNode::FunctionCall {
                syntax_id: Some(syntax_id),
                name,
                ..
            } => {
                self.call(frame, node, *syntax_id, name);
                self.scan_children(node, frame);
            }
            AstNode::QualifiedFunctionCall { path, .. } => {
                let syntax_id = path.syntax_id();
                let target =
                    syntax_id.and_then(|id| self.target(id, ReferenceKind::QualifiedFunctionCall));
                let routine = target.is_some_and(|target| {
                    self.resolved
                        .symbol(target)
                        .is_some_and(|symbol| symbol.kind == SymbolKind::Routine)
                });
                if routine {
                    self.routine_call(frame, node, target, &path.joined());
                } else if syntax_id.is_some_and(|id| {
                    self.typed
                        .call_signature(id)
                        .is_some_and(|signature| signature.procedure)
                }) {
                    self.note(
                        frame,
                        node,
                        format!("calls the '{{pro ...}}' routine value '{}'", path.joined()),
                    );
                }
                self.scan_children(node, frame);
            }
            AstNode::Invoke { callee, .. } => {
                if callee_anchor(callee).is_some_and(|id| self.typed.is_procedure_invoke(id)) {
                    self.note(frame, node, "calls a '{pro ...}' routine value".to_string());
                }
                self.scan_children(node, frame);
            }
            AstNode::MethodCall {
                syntax_id,
                object,
                method,
                ..
            } => {
                let target = syntax_id.and_then(|id| self.typed.method_call_target(id));
                let is_proc_call = target.is_some_and(|target| self.is_procedure(target))
                    || syntax_id.is_some_and(|id| {
                        (self.typed.is_constraint_call_site(id) || target.is_some())
                            && self
                                .typed
                                .call_signature(id)
                                .is_some_and(|signature| signature.procedure)
                    });
                if is_proc_call {
                    self.note(frame, node, format!("calls the 'pro' method '{method}'"));
                } else if target.is_none() && (method == "lock" || method == "unlock") {
                    self.note(frame, node, format!("calls '.{method}()' on a mutex"));
                } else if target.is_none() && MUTATING_METHODS.contains(&method.as_str()) {
                    if let Some(name) = self.global_root(object) {
                        self.note(
                            frame,
                            node,
                            format!("changes the global '{name}' with '.{method}()'"),
                        );
                    }
                }
                self.scan_children(node, frame);
            }
            AstNode::BinaryOp {
                op: BinaryOperator::Pipe,
                right,
                ..
            } => {
                match strip(right) {
                    AstNode::AsyncStage => {
                        self.note(frame, node, "starts an eventual with '| async'".to_string())
                    }
                    AstNode::AwaitStage => {
                        self.note(frame, node, "awaits an eventual with '| await'".to_string())
                    }
                    other if self.is_sender(other) => {
                        self.note(frame, node, "sends on a channel".to_string())
                    }
                    _ => {}
                }
                self.scan_children(node, frame);
            }
            AstNode::ChannelAccess { endpoint, .. } => {
                let what = match endpoint {
                    ChannelEndpoint::Tx => "takes a channel's sender endpoint '[tx]'",
                    ChannelEndpoint::Rx => "receives from a channel with '[rx]'",
                };
                self.note(frame, node, what.to_string());
                self.scan_children(node, frame);
            }
            AstNode::Select { .. } => {
                self.note(frame, node, "waits on channels with 'select'".to_string());
                self.scan_children(node, frame);
            }
            AstNode::UnaryOp {
                op: UnaryOperator::Ref,
                ..
            } => {
                self.note(frame, node, "constructs a pointer with '[ref]'".to_string());
                self.scan_children(node, frame);
            }
            AstNode::OwnershipOp {
                options, operand, ..
            } => {
                if options.contains(&OwnershipOption::Weak) {
                    self.note(
                        frame,
                        node,
                        "creates a weak pointer with '[weak]'".to_string(),
                    );
                } else if options.contains(&OwnershipOption::Upgrade) {
                    self.note(
                        frame,
                        node,
                        "upgrades a weak pointer with '[upg]'".to_string(),
                    );
                } else if options.contains(&OwnershipOption::Mutable) {
                    if let Some(name) = self.global_root(operand) {
                        self.note(frame, node, format!("lends the global '{name}' mutably"));
                    }
                }
                self.scan_children(node, frame);
            }
            AstNode::Assignment { target, .. } => {
                if matches!(
                    strip(target),
                    AstNode::UnaryOp {
                        op: UnaryOperator::Deref,
                        ..
                    }
                ) {
                    self.note(
                        frame,
                        node,
                        "writes through a pointer with '[drf]'".to_string(),
                    );
                } else if let Some(name) = self.global_root(target) {
                    self.note(frame, node, format!("writes the global '{name}'"));
                }
                self.scan_children(node, frame);
            }
            _ => self.scan_children(node, frame),
        }
    }

    fn scan_children(&mut self, node: &AstNode, frame: Option<usize>) {
        for child in node.children() {
            self.scan(child, frame);
        }
    }

    fn scan_routine(&mut self, node: &AstNode, pure: Option<(String, PureKind)>) {
        let frame = pure.map(|(label, kind)| {
            self.frames.push(Frame {
                label,
                kind,
                origin: origin_near(self.resolved, node),
                effect: None,
            });
            self.frames.len() - 1
        });
        if let AstNode::FunDecl { params, .. }
        | AstNode::ProDecl { params, .. }
        | AstNode::LogDecl { params, .. }
        | AstNode::AnonymousFun { params, .. }
        | AstNode::AnonymousPro { params, .. } = node
        {
            for default in params.iter().filter_map(|param| param.default.as_ref()) {
                self.scan(default, frame);
            }
        }
        self.scan_children(node, frame);
        if let Some(index) = frame {
            self.finish(index);
        }
    }

    fn finish(&mut self, index: usize) {
        let Some((effect, at)) = self.frames[index].effect.take() else {
            return;
        };
        let frame = &self.frames[index];
        let (message, kind) = match frame.kind {
            PureKind::Fun => (
                format!(
                    "{} {effect}; a 'fun' is pure, so a routine with effects must be declared 'pro'",
                    frame.label
                ),
                "fun",
            ),
            PureKind::Log => (
                format!(
                    "{} {effect}; a 'log' is pure, so move the effect into a 'pro'",
                    frame.label
                ),
                "log",
            ),
        };
        let mut found = error(message, at.or_else(|| frame.origin.clone()));
        if let Some(origin) = frame.origin.clone() {
            found = found.with_related_origin(origin, format!("declared '{kind}' here"));
        }
        self.errors.push(found);
    }

    /// Record the first effect of the innermost pure routine.
    fn note(&mut self, frame: Option<usize>, node: &AstNode, effect: String) {
        let Some(index) = frame else {
            return;
        };
        if self.frames[index].effect.is_none() {
            self.frames[index].effect = Some((effect, origin_near(self.resolved, node)));
        }
    }

    /// A plain call: an intrinsic, a named routine, or a routine value.
    fn call(&mut self, frame: Option<usize>, node: &AstNode, syntax_id: SyntaxNodeId, name: &str) {
        if let Some(intrinsic) = self
            .typed
            .typed_node(syntax_id)
            .and_then(|typed| typed.intrinsic_id)
            .and_then(intrinsic_by_id)
        {
            if let Some(effect) = intrinsic_effect(intrinsic) {
                self.note(
                    frame,
                    node,
                    format!(
                        "calls '.{}', which uses {}",
                        intrinsic.name,
                        effect.as_str()
                    ),
                );
            }
            return;
        }
        let target = self.target(syntax_id, ReferenceKind::FunctionCall);
        let routine = target.is_some_and(|target| {
            self.resolved
                .symbol(target)
                .is_some_and(|symbol| symbol.kind == SymbolKind::Routine)
        });
        if routine {
            self.routine_call(frame, node, target, name);
        } else if self
            .typed
            .call_signature(syntax_id)
            .is_some_and(|signature| signature.procedure)
        {
            self.note(
                frame,
                node,
                format!("calls the '{{pro ...}}' routine value '{name}'"),
            );
        }
    }

    fn routine_call(
        &mut self,
        frame: Option<usize>,
        node: &AstNode,
        target: Option<SymbolId>,
        name: &str,
    ) {
        let Some(target) = target.filter(|target| self.is_procedure(*target)) else {
            return;
        };
        let effect = if self.resolved.foreign_routine(target).is_some() {
            format!("calls the C import '{name}'")
        } else {
            format!("calls the 'pro' '{name}'")
        };
        self.note(frame, node, effect);
    }

    /// The name of the global binding a place is rooted at: `g`, `g.field`,
    /// `g[0]`, and `ns::g` all root at a global.
    fn global_root(&self, place: &AstNode) -> Option<String> {
        let (syntax_id, kind, name) = match strip(place) {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                name,
            } => (*syntax_id, ReferenceKind::Identifier, name.clone()),
            AstNode::QualifiedIdentifier { path } => (
                path.syntax_id()?,
                ReferenceKind::QualifiedIdentifier,
                path.joined(),
            ),
            AstNode::FieldAccess { object, .. } => return self.global_root(object),
            AstNode::IndexAccess { container, .. } => return self.global_root(container),
            AstNode::OwnershipOp { operand, .. } => return self.global_root(operand),
            _ => return None,
        };
        self.target(syntax_id, kind)
            .filter(|symbol| self.is_global(*symbol))
            .map(|_| name)
    }

    fn target(&self, syntax_id: SyntaxNodeId, kind: ReferenceKind) -> Option<SymbolId> {
        self.resolved
            .reference_at(syntax_id, kind)
            .and_then(|reference| reference.resolved)
    }

    fn is_procedure(&self, symbol: SymbolId) -> bool {
        self.typed
            .typed_symbol(symbol)
            .is_some_and(|symbol| symbol.is_procedure)
    }

    fn is_global(&self, symbol: SymbolId) -> bool {
        let Some(symbol) = self.resolved.symbol(symbol) else {
            return false;
        };
        matches!(
            symbol.kind,
            SymbolKind::ValueBinding | SymbolKind::LabelBinding | SymbolKind::DestructureBinding
        ) && self.resolved.scope(symbol.scope).is_some_and(|scope| {
            matches!(
                scope.kind,
                ScopeKind::ProgramRoot { .. }
                    | ScopeKind::NamespaceRoot { .. }
                    | ScopeKind::SourceUnitRoot { .. }
            )
        })
    }

    fn expr_type_id(&self, node: &AstNode) -> Option<crate::CheckedTypeId> {
        let node = strip(node);
        if let Some(id) = own_syntax_id(node) {
            if let Some(ty) = self.typed.typed_node(id).and_then(|n| n.inferred_type) {
                return Some(ty);
            }
        }
        match node {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => self
                .target(*syntax_id, ReferenceKind::Identifier)
                .and_then(|symbol| self.typed.typed_symbol(symbol))
                .and_then(|symbol| symbol.declared_type),
            AstNode::QualifiedIdentifier { path } => path
                .syntax_id()
                .and_then(|id| self.target(id, ReferenceKind::QualifiedIdentifier))
                .and_then(|symbol| self.typed.typed_symbol(symbol))
                .and_then(|symbol| symbol.declared_type),
            AstNode::FieldAccess { object, field } => {
                let obj_ty = self.expr_type_id(object)?;
                let apparent = crate::exprs::helpers::apparent_type_id(self.typed, obj_ty).ok()?;
                let inner = match self.typed.type_table().get(apparent)? {
                    CheckedType::Borrowed { inner, .. }
                    | CheckedType::Owned { inner }
                    | CheckedType::Pointer { target: inner, .. } => {
                        crate::exprs::helpers::apparent_type_id(self.typed, *inner).ok()?
                    }
                    _ => apparent,
                };
                match self.typed.type_table().get(inner)? {
                    CheckedType::Record { fields } => fields.get(field).copied(),
                    _ => None,
                }
            }
            AstNode::IndexAccess { container, .. } => {
                let cont_ty = self.expr_type_id(container)?;
                let apparent = crate::exprs::helpers::apparent_type_id(self.typed, cont_ty).ok()?;
                let inner = match self.typed.type_table().get(apparent)? {
                    CheckedType::Borrowed { inner, .. }
                    | CheckedType::Owned { inner }
                    | CheckedType::Pointer { target: inner, .. } => {
                        crate::exprs::helpers::apparent_type_id(self.typed, *inner).ok()?
                    }
                    _ => apparent,
                };
                match self.typed.type_table().get(inner)? {
                    CheckedType::Array { element_type, .. }
                    | CheckedType::Vector { element_type }
                    | CheckedType::Sequence { element_type } => Some(*element_type),
                    CheckedType::Map { value_type, .. } => Some(*value_type),
                    _ => None,
                }
            }
            AstNode::OwnershipOp { operand, .. } => self.expr_type_id(operand),
            _ => None,
        }
    }

    fn is_sender(&self, node: &AstNode) -> bool {
        if matches!(
            strip(node),
            AstNode::ChannelAccess {
                endpoint: ChannelEndpoint::Tx,
                ..
            }
        ) {
            return true;
        }
        let Some(type_id) = self.expr_type_id(node) else {
            return false;
        };
        let apparent =
            crate::exprs::helpers::apparent_type_id(self.typed, type_id).unwrap_or(type_id);
        let checked = match self.typed.type_table().get(apparent) {
            Some(CheckedType::Borrowed { inner, .. }) => {
                let inner_app =
                    crate::exprs::helpers::apparent_type_id(self.typed, *inner).unwrap_or(*inner);
                self.typed.type_table().get(inner_app)
            }
            other => other,
        };
        matches!(checked, Some(CheckedType::ChannelSender { .. }))
    }
}

fn strip(mut node: &AstNode) -> &AstNode {
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner;
    }
    node
}

fn own_syntax_id(node: &AstNode) -> Option<SyntaxNodeId> {
    match node {
        AstNode::AnonymousFun { syntax_id, .. } | AstNode::AnonymousPro { syntax_id, .. } => {
            *syntax_id
        }
        AstNode::QualifiedFunctionCall { path, .. } | AstNode::QualifiedIdentifier { path } => {
            path.syntax_id()
        }
        other => other.syntax_id(),
    }
}

/// The origin of a node, or of its first descendant that has one.
fn origin_near(resolved: &ResolvedProgram, node: &AstNode) -> Option<SyntaxOrigin> {
    own_syntax_id(node)
        .and_then(|id| resolved.syntax_index().origin(id).cloned())
        .or_else(|| {
            node.children()
                .into_iter()
                .find_map(|child| origin_near(resolved, child))
        })
}

fn error(message: String, origin: Option<SyntaxOrigin>) -> TypecheckError {
    match origin {
        Some(origin) => TypecheckError::with_origin(TypecheckErrorKind::Effect, message, origin),
        None => TypecheckError::new(TypecheckErrorKind::Effect, message),
    }
}
