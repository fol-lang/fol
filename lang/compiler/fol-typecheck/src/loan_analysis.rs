//! Loan flow through values that hold borrows.
//!
//! A record field, container element, shell, or closure environment of a
//! borrowed type keeps a loan of the owner it was built from. This pass walks
//! every routine, follows those loans from binding to binding, and refuses a
//! program in which one outlives its owner or meets a conflicting access:
//!
//! - returning or reporting a value that holds a loan of a local;
//! - storing a loan into a place that outlives the owner;
//! - moving, reassigning, or mutably borrowing an owner while a value holding
//!   its loan is still used later;
//! - storing a loan of a temporary.
//!
//! A holder is live while a later statement, a deferred block, a loop back
//! edge, or its own finalizer can still reach the loan. A loan into the
//! contents of a borrowed binding names that binding as its owner: writing
//! through the binding conflicts with it, but the pointee outlives the routine.

use crate::exprs::bindings::ownership_moves_on_transfer;
use crate::exprs::containers::{container_method_params, mutating_container_method};
use crate::exprs::helpers::{
    apparent_type_id, node_origin, strip_comments, type_contains_fin, type_is_eventual,
};
use crate::types::RoutineType;
use crate::{CheckedType, CheckedTypeId, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{
    AstNode, BinaryOperator, BindingPattern, CallSurface, Literal, LoopCondition, OwnershipOption,
    ParsedSourceUnitKind, RoutineCapture, SyntaxNodeId, SyntaxOrigin, UnaryOperator, WhenCase,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::rc::Rc;

type Checked<T> = Result<T, TypecheckError>;

/// A loan held by a value. An owner of `None` is a temporary.
#[derive(Clone)]
struct Loan {
    owner: Option<SymbolId>,
    owner_type: Option<CheckedTypeId>,
    mutable: bool,
    /// The fields that lead from the owner to the lent part.
    place: Vec<String>,
    /// The record field of the holder that carries the loan, when known.
    field: Option<String>,
    origin: Option<SyntaxOrigin>,
}

impl Loan {
    fn same(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.mutable == other.mutable
            && self.place == other.place
            && self.field == other.field
    }

    /// Whether the lent part and another part of the owner share storage.
    fn overlaps(&self, place: &[String]) -> bool {
        self.place
            .iter()
            .zip(place)
            .all(|(lent, used)| lent == used)
    }
}

type Loans = Vec<Loan>;

/// The loans every binding holds at one program point.
#[derive(Clone, Default)]
struct State {
    held: BTreeMap<SymbolId, Loans>,
    dead: bool,
}

impl State {
    fn same_loans(&self, other: &Self) -> bool {
        self.held.len() == other.held.len()
            && self.held.iter().all(|(symbol, loans)| {
                other
                    .held
                    .get(symbol)
                    .is_some_and(|others| others.len() == loans.len())
            })
    }

    /// Join the states of the paths that reach the same point.
    fn join(paths: Vec<State>) -> State {
        let mut joined = State {
            held: BTreeMap::new(),
            dead: true,
        };
        for path in paths.into_iter().filter(|path| !path.dead) {
            joined.dead = false;
            for (symbol, loans) in path.held {
                add_loans(joined.held.entry(symbol).or_default(), loans);
            }
        }
        joined
    }
}

/// The code that can run after the point being checked, innermost first.
struct Live<'l> {
    rest: Rest<'l>,
    next: Option<&'l Live<'l>>,
}

impl Live<'_> {
    /// Nothing but deferred blocks and finalizers runs afterwards.
    fn end() -> Self {
        Live {
            rest: Rest::Nodes(Vec::new()),
            next: None,
        }
    }
}

enum Rest<'l> {
    Nodes(Vec<&'l AstNode>),
    Body(&'l [AstNode]),
    /// The back edge of a loop whose bindings live in frames from `depth` on.
    Loop {
        condition: &'l LoopCondition,
        body: &'l [AstNode],
        depth: usize,
    },
}

/// How a statement list treats the loan of one holder.
#[derive(PartialEq, Eq)]
enum BodyUse {
    Used,
    Replaced,
    Untouched,
}

/// What an expression's value is needed for.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Want {
    Nothing,
    Read,
    Take,
}

/// An access to an owner, checked against the loans held on it.
#[derive(Clone, Copy)]
enum Access<'l> {
    Read,
    Write,
    Replace,
    Move,
    Borrow { mutable: bool },
    Receiver { method: &'l str, mutable: bool },
}

impl Access<'_> {
    fn exclusive(self) -> bool {
        match self {
            Access::Read => false,
            Access::Write | Access::Replace | Access::Move => true,
            Access::Borrow { mutable } | Access::Receiver { mutable, .. } => mutable,
        }
    }
}

/// Which held loans a store overwrites.
#[derive(Clone, Copy)]
enum Overwrite<'l> {
    All,
    Field(&'l str),
    Nothing,
}

/// The way a value leaves its routine.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Exit {
    Return,
    Report,
}

/// One lexical scope of the routine being walked.
#[derive(Default)]
struct Frame<'a> {
    names: BTreeMap<&'a str, SymbolId>,
    symbols: Vec<SymbolId>,
    deferred: Vec<&'a AstNode>,
    tasks: Vec<Loans>,
}

/// The borrowed types reachable from a type.
#[derive(Default)]
struct Reach {
    /// A routine value or eventual hides the loans it holds, and a generic
    /// parameter hides the components it stands for.
    opaque: bool,
    types: BTreeSet<CheckedTypeId>,
}

type ReachCache = RefCell<BTreeMap<CheckedTypeId, Rc<Reach>>>;

/// What routines keep of the borrows that they are given.
#[derive(Default)]
struct Stores {
    /// The parameters of each routine whose stores are all recorded.
    known: BTreeMap<SymbolId, Vec<String>>,
    /// A routine, the parameter that keeps a loan, and the one it comes from.
    kept: BTreeSet<(SymbolId, String, String)>,
}

/// An argument of a call.
struct Operand {
    root: Option<SymbolId>,
    slot: Option<CheckedTypeId>,
    loans: Loans,
    /// The parameter that takes the argument, where it is a single one.
    param: Option<String>,
}

struct Analysis<'a> {
    typed: &'a TypedProgram,
    resolved: &'a ResolvedProgram,
    bindings: &'a BindingIndex<'a>,
    pointees: &'a ReachCache,
    components: &'a ReachCache,
    stores: &'a RefCell<Stores>,
    /// The declared routine that is walked.
    current: Option<SymbolId>,
    frames: Vec<Frame<'a>>,
    /// Loans held by operands evaluated before the one being checked.
    temporaries: Vec<Loans>,
    /// The channel each sender binding was taken from.
    senders: BTreeMap<SymbolId, SymbolId>,
    breaks: Vec<Vec<State>>,
    return_type: Option<CheckedTypeId>,
    error_type: Option<CheckedTypeId>,
    statement: Option<&'a AstNode>,
}

type BindingKey<'a> = (Option<&'a str>, usize, usize, &'a str);
type BindingIndex<'a> = HashMap<BindingKey<'a>, SymbolId>;

fn binding_key<'a>(origin: &'a SyntaxOrigin, name: &'a str) -> BindingKey<'a> {
    (origin.file.as_deref(), origin.line, origin.column, name)
}

/// Check every routine of the program for loans that outlive their owners.
pub(crate) fn validate_loans(typed: &TypedProgram) -> Vec<TypecheckError> {
    let resolved = typed.resolved();
    let mut bindings = BindingIndex::new();
    let mut declared = BindingIndex::new();
    for (id, symbol) in resolved.symbols.iter_with_ids() {
        let local = matches!(
            symbol.kind,
            SymbolKind::ValueBinding | SymbolKind::LabelBinding | SymbolKind::DestructureBinding
        );
        if let (true, Some(origin)) = (local, symbol.origin.as_ref()) {
            bindings.insert(binding_key(origin, &symbol.name), id);
        }
        if let (SymbolKind::Routine, Some(origin)) = (symbol.kind, symbol.origin.as_ref()) {
            declared.insert(binding_key(origin, &symbol.name), id);
        }
    }
    let pointees = ReachCache::default();
    let components = ReachCache::default();
    let mut routines = Vec::new();
    for unit in &resolved.syntax().source_units {
        if unit.kind != ParsedSourceUnitKind::Build {
            for item in &unit.items {
                collect_routines(&item.node, &mut routines);
            }
        }
    }
    let routines: Vec<_> = routines
        .into_iter()
        .map(|node| (node, declared_routine(resolved, &declared, node)))
        .collect();
    let stores = RefCell::new(Stores {
        known: routines
            .iter()
            .filter_map(|&(node, symbol)| Some((symbol?, plain_parameters(node)?)))
            .collect(),
        kept: BTreeSet::new(),
    });
    // What a routine keeps can depend on the routines that it calls.
    loop {
        let known = stores.borrow().kept.len();
        let mut errors = Vec::new();
        for &(node, symbol) in &routines {
            let mut analysis = Analysis {
                typed,
                resolved,
                bindings: &bindings,
                pointees: &pointees,
                components: &components,
                stores: &stores,
                current: symbol,
                frames: Vec::new(),
                temporaries: Vec::new(),
                senders: BTreeMap::new(),
                breaks: Vec::new(),
                return_type: None,
                error_type: None,
                statement: None,
            };
            if let Err(error) = analysis.routine(node) {
                errors.push(error);
            }
        }
        if stores.borrow().kept.len() == known {
            return errors;
        }
    }
}

/// The symbol that a routine declaration introduces.
fn declared_routine(
    resolved: &ResolvedProgram,
    declared: &BindingIndex<'_>,
    node: &AstNode,
) -> Option<SymbolId> {
    let (AstNode::FunDecl {
        syntax_id, name, ..
    }
    | AstNode::ProDecl {
        syntax_id, name, ..
    }) = node
    else {
        return None;
    };
    let origin = resolved.syntax_index().origin((*syntax_id)?)?;
    declared.get(&binding_key(origin, name)).copied()
}

/// The parameters of a routine, unless a closure in it can write through them.
fn plain_parameters(node: &AstNode) -> Option<Vec<String>> {
    fn writes(node: &AstNode) -> bool {
        let mut found = matches!(
            node,
            AstNode::AnonymousFun { captures, .. } | AstNode::AnonymousPro { captures, .. }
                if captures.iter().any(|capture| {
                    capture.mutable || capture.operation == Some(OwnershipOption::Move)
                })
        );
        node.for_each_child(&mut |child| found = found || writes(child));
        found
    }
    let (AstNode::FunDecl { params, .. } | AstNode::ProDecl { params, .. }) = node else {
        return None;
    };
    let names = params.iter().map(|param| param.name.clone());
    (!writes(node)).then(|| names.collect())
}

fn collect_routines<'a>(node: &'a AstNode, routines: &mut Vec<&'a AstNode>) {
    if node.is_erased_declaration() {
        return;
    }
    if matches!(
        node,
        AstNode::FunDecl { .. }
            | AstNode::ProDecl { .. }
            | AstNode::AnonymousFun { .. }
            | AstNode::AnonymousPro { .. }
    ) {
        routines.push(node);
    }
    node.for_each_child(&mut |child| collect_routines(child, routines));
}

fn add_loans(target: &mut Loans, loans: Loans) {
    for loan in loans {
        if !target.iter().any(|held| held.same(&loan)) {
            target.push(loan);
        }
    }
}

fn untagged(mut loans: Loans) -> Loans {
    let mut result = Loans::new();
    for loan in &mut loans {
        loan.field = None;
    }
    add_loans(&mut result, loans);
    result
}

fn ownership(node: &AstNode) -> Option<(&[OwnershipOption], &AstNode)> {
    match strip_comments(node) {
        AstNode::OwnershipOp {
            options, operand, ..
        } => Some((options, operand)),
        _ => None,
    }
}

fn is_borrow(node: &AstNode) -> bool {
    ownership(node).is_some_and(|(options, _)| options.contains(&OwnershipOption::Borrow))
}

/// The identifier a place is rooted in.
fn place_root(node: &AstNode) -> Option<&AstNode> {
    match strip_comments(node) {
        root @ AstNode::Identifier { .. } => Some(root),
        AstNode::FieldAccess { object, .. } => place_root(object),
        AstNode::IndexAccess { container, .. }
        | AstNode::SliceAccess { container, .. }
        | AstNode::PatternAccess { container, .. } => place_root(container),
        AstNode::ChannelAccess { channel, .. } => place_root(channel),
        AstNode::UnaryOp {
            op: UnaryOperator::Deref,
            operand,
        } => place_root(operand),
        _ => None,
    }
}

/// The fields that lead from the root of a place to it, up to the first step
/// that is not a field.
fn place_fields(node: &AstNode) -> Vec<String> {
    let mut fields = Vec::new();
    let mut node = strip_comments(node);
    loop {
        node = strip_comments(match node {
            AstNode::FieldAccess { object, field } => {
                fields.push(field.clone());
                object
            }
            AstNode::IndexAccess { container, .. }
            | AstNode::SliceAccess { container, .. }
            | AstNode::PatternAccess { container, .. } => {
                fields.clear();
                container
            }
            AstNode::ChannelAccess { channel: inner, .. }
            | AstNode::OwnershipOp { operand: inner, .. }
            | AstNode::UnaryOp { operand: inner, .. } => {
                fields.clear();
                inner
            }
            _ => break,
        });
    }
    fields.reverse();
    fields
}

fn identifier_name(node: &AstNode) -> Option<&str> {
    match strip_comments(node) {
        AstNode::Identifier { name, .. } => Some(name),
        _ => None,
    }
}

/// The field written or read directly on a binding, as in `holder.field`.
fn direct_field(node: &AstNode) -> Option<&str> {
    match strip_comments(node) {
        AstNode::FieldAccess { object, field } => identifier_name(object).map(|_| field.as_str()),
        _ => None,
    }
}

fn case_parts(case: &WhenCase) -> (Option<&AstNode>, &[AstNode]) {
    match case {
        WhenCase::Case { condition, body } => (Some(condition), body),
        WhenCase::Is { value, body } => (Some(value), body),
        WhenCase::In { range, body } => (Some(range), body),
        WhenCase::Has { member, body } => (Some(member), body),
        WhenCase::On { channel, body } => (Some(channel), body),
        WhenCase::Of { body, .. } => (None, body),
    }
}

impl<'a> Analysis<'a> {
    // ---- Types --------------------------------------------------------------

    fn symbol_type(&self, symbol: SymbolId) -> Option<CheckedTypeId> {
        self.typed.typed_symbol(symbol)?.declared_type
    }

    fn apparent(&self, type_id: CheckedTypeId) -> Option<&'a CheckedType> {
        let apparent = apparent_type_id(self.typed, type_id).ok()?;
        self.typed.type_table().get(apparent)
    }

    fn borrowed(&self, type_id: CheckedTypeId) -> Option<(CheckedTypeId, bool)> {
        match self.typed.type_table().get(type_id) {
            Some(CheckedType::Borrowed { inner, mutable, .. }) => Some((*inner, *mutable)),
            _ => None,
        }
    }

    fn symbol_is_borrowed(&self, symbol: SymbolId) -> bool {
        self.symbol_type(symbol)
            .is_some_and(|type_id| self.borrowed(type_id).is_some())
    }

    fn lifetime(&self, type_id: CheckedTypeId) -> Option<&'a str> {
        match self.typed.type_table().get(type_id) {
            Some(CheckedType::Borrowed { lifetime, .. }) => lifetime.as_deref(),
            _ => None,
        }
    }

    /// The borrowed type a value slot expects, below any optional or error shell.
    fn expected_borrow(&self, type_id: CheckedTypeId) -> Option<bool> {
        match self.typed.type_table().get(type_id)? {
            CheckedType::Borrowed { mutable, .. } => Some(*mutable),
            CheckedType::Optional { inner } | CheckedType::Error { inner: Some(inner) } => {
                self.expected_borrow(*inner)
            }
            _ => None,
        }
    }

    /// Collect the pointees a type's borrows lead to, or every component type.
    fn reach(&self, type_id: CheckedTypeId, only_pointees: bool) -> Rc<Reach> {
        let cache = if only_pointees {
            self.pointees
        } else {
            self.components
        };
        if let Some(known) = cache.borrow().get(&type_id) {
            return known.clone();
        }
        let mut reach = Reach::default();
        self.collect_reach(type_id, only_pointees, &mut BTreeSet::new(), &mut reach);
        let reach = Rc::new(reach);
        cache.borrow_mut().insert(type_id, reach.clone());
        reach
    }

    fn collect_reach(
        &self,
        type_id: CheckedTypeId,
        only_pointees: bool,
        visited: &mut BTreeSet<CheckedTypeId>,
        reach: &mut Reach,
    ) {
        if !visited.insert(type_id) {
            return;
        }
        if !only_pointees {
            reach.types.insert(type_id);
        }
        let mut nested: Vec<CheckedTypeId> = Vec::new();
        nested.extend(self.typed.apparent_type_override(type_id));
        match self.typed.type_table().get(type_id) {
            Some(CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            }) => reach.opaque |= !only_pointees,
            Some(CheckedType::Declared { symbol, args, .. }) => {
                nested.extend(args);
                if nested.len() == args.len() {
                    nested.extend(self.symbol_type(*symbol));
                }
            }
            Some(CheckedType::Borrowed { inner, .. }) => {
                if only_pointees {
                    reach.types.insert(*inner);
                    reach
                        .types
                        .extend(apparent_type_id(self.typed, *inner).ok());
                }
                nested.push(*inner);
            }
            Some(CheckedType::Array { element_type, .. })
            | Some(CheckedType::Vector { element_type })
            | Some(CheckedType::Sequence { element_type })
            | Some(CheckedType::Channel { element_type })
            | Some(CheckedType::ChannelSender { element_type })
            | Some(CheckedType::ChannelReceiver { element_type }) => nested.push(*element_type),
            Some(CheckedType::Set { member_types }) => nested.extend(member_types),
            Some(CheckedType::Relation { columns }) => nested.extend(columns),
            Some(CheckedType::Map {
                key_type,
                value_type,
            }) => nested.extend([*key_type, *value_type]),
            Some(CheckedType::Optional { inner }) | Some(CheckedType::Owned { inner }) => {
                nested.push(*inner);
            }
            Some(CheckedType::Pointer { target, .. }) => nested.push(*target),
            Some(CheckedType::Error { inner }) => nested.extend(*inner),
            Some(CheckedType::Record { fields }) => nested.extend(fields.values()),
            Some(CheckedType::Entry { variants }) => nested.extend(variants.values().flatten()),
            Some(CheckedType::Routine(_)) | Some(CheckedType::Eventual { .. }) => {
                reach.opaque = true;
            }
            Some(CheckedType::ForeignHandle { .. }) | Some(CheckedType::Builtin(_)) | None => {}
        }
        for inner in nested {
            self.collect_reach(inner, only_pointees, visited, reach);
        }
    }

    /// Whether a value of `sink` has room for `loan`.
    fn can_hold(&self, sink: CheckedTypeId, loan: &Loan) -> bool {
        let pointees = self.reach(sink, true);
        if pointees.opaque {
            return true;
        }
        if pointees.types.is_empty() {
            return false;
        }
        let Some(owner_type) = loan.owner_type else {
            return true;
        };
        let components = self.reach(owner_type, false);
        components.opaque
            || pointees
                .types
                .iter()
                .any(|pointee| components.types.contains(pointee))
    }

    fn keep(&self, mut loans: Loans, sink: Option<CheckedTypeId>) -> Loans {
        if let Some(sink) = sink {
            loans.retain(|loan| self.can_hold(sink, loan));
        }
        loans
    }

    fn call_syntax(node: &AstNode) -> Option<SyntaxNodeId> {
        match strip_comments(node) {
            AstNode::FunctionCall { syntax_id, .. } | AstNode::MethodCall { syntax_id, .. } => {
                *syntax_id
            }
            AstNode::QualifiedFunctionCall { path, .. } => path.syntax_id(),
            _ => None,
        }
    }

    /// The checked type of a place or call; other expressions have none here.
    fn type_of(&self, node: &AstNode) -> Option<CheckedTypeId> {
        match strip_comments(node) {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => self.symbol_type(self.reference(*syntax_id, ReferenceKind::Identifier)?),
            AstNode::FieldAccess { object, field } => {
                let object = self.type_of(object)?;
                match self.apparent(object)? {
                    CheckedType::Record { fields } => fields.get(field).copied(),
                    CheckedType::Entry { .. } => Some(object),
                    _ => None,
                }
            }
            AstNode::IndexAccess { container, .. } => {
                match self.apparent(self.type_of(container)?)? {
                    CheckedType::Array { element_type, .. }
                    | CheckedType::Vector { element_type }
                    | CheckedType::Sequence { element_type } => Some(*element_type),
                    CheckedType::Map { value_type, .. } => Some(*value_type),
                    _ => None,
                }
            }
            AstNode::SliceAccess { container, .. } => self.type_of(container),
            AstNode::PatternAccess {
                container,
                patterns,
            } if patterns.is_empty() => self.shell_content(self.type_of(container)?),
            AstNode::OwnershipOp {
                options, operand, ..
            } if options.iter().all(|option| {
                matches!(
                    option,
                    OwnershipOption::Move | OwnershipOption::Copy | OwnershipOption::Clone
                )
            }) =>
            {
                self.type_of(operand)
            }
            AstNode::UnaryOp {
                op: UnaryOperator::Unwrap | UnaryOperator::Deref,
                operand,
            } => self.shell_content(self.type_of(operand)?),
            call @ (AstNode::FunctionCall { .. }
            | AstNode::MethodCall { .. }
            | AstNode::QualifiedFunctionCall { .. }) => {
                let syntax_id = Self::call_syntax(call)?;
                self.typed
                    .call_signature(syntax_id)
                    .and_then(|signature| signature.return_type)
                    .or_else(|| self.typed.typed_node(syntax_id)?.inferred_type)
            }
            _ => None,
        }
    }

    fn shell_content(&self, type_id: CheckedTypeId) -> Option<CheckedTypeId> {
        match self.apparent(type_id)? {
            CheckedType::Optional { inner } => Some(*inner),
            CheckedType::Error { inner } => *inner,
            CheckedType::Pointer { target, .. } => Some(*target),
            _ => None,
        }
    }

    // ---- Symbols and errors -------------------------------------------------

    fn reference(&self, syntax_id: SyntaxNodeId, kind: ReferenceKind) -> Option<SymbolId> {
        self.resolved.reference_at(syntax_id, kind)?.resolved
    }

    /// The frame that declares `symbol`, when it belongs to this routine.
    fn frame_of(&self, symbol: SymbolId) -> Option<usize> {
        self.frames
            .iter()
            .rposition(|frame| frame.symbols.contains(&symbol))
    }

    fn local_symbol(&self, node: &AstNode) -> Option<SymbolId> {
        let AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } = strip_comments(node)
        else {
            return None;
        };
        self.reference(*syntax_id, ReferenceKind::Identifier)
            .filter(|symbol| self.frame_of(*symbol).is_some())
    }

    fn root_symbol(&self, node: &AstNode) -> Option<SymbolId> {
        self.local_symbol(place_root(node)?)
    }

    fn named_local(&self, name: &str) -> Option<SymbolId> {
        self.frames
            .iter()
            .rev()
            .find_map(|frame| frame.names.get(name).copied())
    }

    fn name(&self, symbol: SymbolId) -> &'a str {
        self.resolved
            .symbol(symbol)
            .map_or("value", |symbol| symbol.name.as_str())
    }

    fn origin(&self, node: &AstNode) -> Option<SyntaxOrigin> {
        node_origin(self.resolved, node).or_else(|| node_origin(self.resolved, self.statement?))
    }

    fn error(
        &self,
        kind: TypecheckErrorKind,
        message: String,
        node: &AstNode,
        loan: &Loan,
        label: &str,
    ) -> TypecheckError {
        let error = match self.origin(node) {
            Some(origin) => TypecheckError::with_origin(kind, message, origin),
            None => TypecheckError::new(kind, message),
        };
        match loan.origin.clone() {
            Some(origin) => error.with_related_origin(origin, label),
            None => error,
        }
    }

    fn declare(&mut self, symbol: SymbolId) {
        let name = self.name(symbol);
        if let Some(frame) = self.frames.last_mut() {
            frame.names.insert(name, symbol);
            frame.symbols.push(symbol);
        }
    }

    fn binding(&self, name: &str, syntax_id: Option<SyntaxNodeId>) -> Option<SymbolId> {
        let origin = self.resolved.syntax_index().origin(syntax_id?)?;
        self.bindings.get(&binding_key(origin, name)).copied()
    }

    /// The binding a construct introduces in its own scope, as a pattern,
    /// loop variable, or handler does.
    fn scope_binder(&self, syntax_id: Option<SyntaxNodeId>, name: &str) -> Option<SymbolId> {
        let mut scope = self.resolved.scope_for_syntax(syntax_id?);
        for _ in 0..2 {
            let id = scope?;
            let found = self
                .resolved
                .symbols_in_scope(id)
                .into_iter()
                .find(|symbol| {
                    symbol.name == name
                        && matches!(
                            symbol.kind,
                            SymbolKind::ValueBinding | SymbolKind::LoopBinder
                        )
                });
            if let Some(symbol) = found {
                return Some(symbol.id);
            }
            scope = self.resolved.scope(id)?.parent;
        }
        None
    }

    // ---- Liveness -----------------------------------------------------------

    /// Whether `node` can reach the loan `holder` keeps in `field`.
    fn uses(&self, node: &AstNode, holder: SymbolId, field: Option<&str>) -> bool {
        let captured = |captures: &[RoutineCapture]| {
            captures
                .iter()
                .any(|capture| capture.name == self.name(holder))
        };
        let names_holder = |node: &AstNode| match strip_comments(node) {
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => self.reference(*syntax_id, ReferenceKind::Identifier) == Some(holder),
            _ => false,
        };
        match node {
            AstNode::Identifier { .. } => return names_holder(node),
            AstNode::FieldAccess {
                object,
                field: read,
            } if names_holder(object) => {
                let reaches = match field {
                    Some(field) => field == read,
                    None => self.field_holds_loans(holder, read),
                };
                return reaches || self.finalized(holder);
            }
            AstNode::Assignment { target, value } => {
                let writes_holder = names_holder(target)
                    || matches!(strip_comments(target), AstNode::FieldAccess { object, .. }
                        if names_holder(object) && !self.symbol_is_borrowed(holder));
                if writes_holder {
                    return self.uses(value, holder, field);
                }
            }
            AstNode::FunctionCall {
                syntax_id: Some(syntax_id),
                ..
            } if self.reference(*syntax_id, ReferenceKind::FunctionCall) == Some(holder) => {
                return true;
            }
            AstNode::AnonymousFun { captures, .. }
            | AstNode::AnonymousPro { captures, .. }
            | AstNode::Dfr { captures, .. }
            | AstNode::Edf { captures, .. }
                if captured(captures) =>
            {
                return true;
            }
            _ => {}
        }
        let mut used = false;
        node.for_each_child(&mut |child| used = used || self.uses(child, holder, field));
        used
    }

    /// Whether reading `field` of `holder` can reach a loan it keeps.
    fn field_holds_loans(&self, holder: SymbolId, field: &str) -> bool {
        let Some(CheckedType::Record { fields }) = self
            .symbol_type(holder)
            .filter(|type_id| self.borrowed(*type_id).is_none())
            .and_then(|type_id| self.apparent(type_id))
        else {
            return true;
        };
        fields.get(field).is_none_or(|field| {
            let reach = self.reach(*field, true);
            reach.opaque || !reach.types.is_empty()
        })
    }

    fn body_use(&self, body: &[AstNode], holder: SymbolId, field: Option<&str>) -> BodyUse {
        for statement in body.iter().map(strip_comments) {
            if self.uses(statement, holder, field) {
                return BodyUse::Used;
            }
            match statement {
                AstNode::Return { .. } => return BodyUse::Replaced,
                AstNode::Assignment { target, .. } if !self.symbol_is_borrowed(holder) => {
                    let whole = self.local_symbol(target) == Some(holder);
                    let part = field.is_some()
                        && direct_field(target) == field
                        && self.root_symbol(target) == Some(holder);
                    if whole || part {
                        return BodyUse::Replaced;
                    }
                }
                _ => {}
            }
        }
        BodyUse::Untouched
    }

    fn finalized(&self, holder: SymbolId) -> bool {
        self.symbol_type(holder)
            .is_some_and(|type_id| type_contains_fin(self.typed, type_id))
    }

    /// Whether the loan `holder` keeps in `field` can still be reached.
    fn is_live(&self, holder: SymbolId, field: Option<&str>, live: &Live<'_>) -> bool {
        let pending = self
            .symbol_type(holder)
            .is_some_and(|type_id| type_is_eventual(self.typed, type_id));
        let deferred = self
            .frames
            .iter()
            .flat_map(|frame| &frame.deferred)
            .any(|block| self.uses(block, holder, field));
        if pending || deferred || self.finalized(holder) {
            return true;
        }
        let mut point = Some(live);
        while let Some(current) = point {
            match &current.rest {
                Rest::Nodes(nodes) => {
                    if nodes.iter().any(|node| self.uses(node, holder, field)) {
                        return true;
                    }
                }
                Rest::Body(body) => match self.body_use(body, holder, field) {
                    BodyUse::Used => return true,
                    BodyUse::Replaced => return false,
                    BodyUse::Untouched => {}
                },
                Rest::Loop {
                    condition,
                    body,
                    depth,
                } => {
                    let outer = self.frame_of(holder).is_none_or(|frame| frame < *depth);
                    let tested = match condition {
                        LoopCondition::Condition(condition) => self.uses(condition, holder, field),
                        LoopCondition::Iteration { condition, .. } => condition
                            .as_ref()
                            .is_some_and(|condition| self.uses(condition, holder, field)),
                    };
                    if outer && (tested || self.body_use(body, holder, field) == BodyUse::Used) {
                        return true;
                    }
                }
            }
            point = current.next;
        }
        false
    }

    // ---- Accesses and stores ------------------------------------------------

    /// Refuse an access to a part of `owner` that a live loan of it rules out.
    fn access(
        &self,
        state: &State,
        live: &Live<'_>,
        (owner, place): (SymbolId, &[String]),
        access: Access<'_>,
        node: &AstNode,
    ) -> Checked<()> {
        let borrowed = self.symbol_is_borrowed(owner);
        if borrowed && matches!(access, Access::Move) {
            return Ok(());
        }
        let blocks = |loan: &Loan| {
            loan.owner == Some(owner)
                && (access.exclusive() || loan.mutable)
                && loan.overlaps(place)
        };
        let in_flight = self
            .temporaries
            .iter()
            .chain(self.frames.iter().flat_map(|frame| &frame.tasks))
            .flatten()
            .find(|loan| blocks(loan));
        let held = || {
            state.held.iter().find_map(|(holder, loans)| {
                let own = *holder == owner;
                if own && (borrowed || matches!(access, Access::Replace)) {
                    return None;
                }
                loans.iter().find(|loan| {
                    blocks(loan)
                        && (own && matches!(access, Access::Move)
                            || self.is_live(*holder, loan.field.as_deref(), live))
                })
            })
        };
        let Some(loan) = in_flight.or_else(held) else {
            return Ok(());
        };
        let (kind, message, label) = match access {
            Access::Borrow { .. } => (
                TypecheckErrorKind::BorrowConflict,
                "borrow conflicts with an active borrow of the same owner".to_string(),
                "conflicting borrow created here",
            ),
            Access::Receiver { method, .. } => (
                TypecheckErrorKind::BorrowConflict,
                format!("receiver for '{method}' conflicts with an active borrow"),
                "active borrow created here",
            ),
            _ => (
                TypecheckErrorKind::OwnerBorrowed,
                format!(
                    "owner '{}' is inaccessible while borrowed",
                    self.name(owner)
                ),
                "borrow created here",
            ),
        };
        Err(self.error(kind, message, node, loan, label))
    }

    /// Whether storage behind `symbol` belongs to the caller.
    fn outlives_routine(&self, symbol: SymbolId) -> bool {
        self.frame_of(symbol) == Some(0)
            && (self
                .typed
                .typed_symbol(symbol)
                .is_some_and(|symbol| symbol.is_mutex)
                || self
                    .symbol_type(symbol)
                    .and_then(|type_id| self.typed.type_table().get(type_id))
                    .is_some_and(|checked| {
                        matches!(
                            checked,
                            CheckedType::Borrowed { .. }
                                | CheckedType::Channel { .. }
                                | CheckedType::ChannelSender { .. }
                        )
                    }))
    }

    fn dangling_store(&self, owner: SymbolId, holder: SymbolId) -> String {
        format!(
            "cannot store a borrow of the owned local '{}' in '{}'; the borrow would dangle after '{}' goes out of scope",
            self.name(owner),
            self.name(holder),
            self.name(owner)
        )
    }

    /// The single field of a record binding that has room for `loan`.
    fn only_field_for(&self, holder: SymbolId, loan: &Loan) -> Option<String> {
        let type_id = self
            .symbol_type(holder)
            .filter(|type_id| self.borrowed(*type_id).is_none())?;
        let Some(CheckedType::Record { fields }) = self.apparent(type_id) else {
            return None;
        };
        let mut roomy = fields
            .iter()
            .filter(|(_, field)| self.can_hold(**field, loan));
        match (roomy.next(), roomy.next()) {
            (Some((name, _)), None) => Some(name.clone()),
            _ => None,
        }
    }

    /// Record that `holder` now holds `loans`, following mutable loans to the
    /// places behind them.
    fn store(
        &self,
        state: &mut State,
        holder: SymbolId,
        loans: Loans,
        overwrite: Overwrite<'_>,
        node: &AstNode,
    ) -> Checked<()> {
        let holder = self.senders.get(&holder).copied().unwrap_or(holder);
        let holder_type = self.symbol_type(holder);
        let mut loans = self.keep(loans, holder_type);
        for loan in &mut loans {
            if let Overwrite::Field(field) = overwrite {
                loan.field = Some(field.to_string());
            } else if loan.field.is_none() {
                loan.field = self.only_field_for(holder, loan);
            }
        }
        self.record_store(holder, &loans);
        for loan in &loans {
            let Some(owner) = loan.owner else {
                let message = format!(
                    "cannot store a borrow of a temporary value in '{}'; the borrow would dangle after the statement ends",
                    self.name(holder)
                );
                return Err(self.error(
                    TypecheckErrorKind::Ownership,
                    message,
                    node,
                    loan,
                    "borrow created here",
                ));
            };
            if self.outlives_routine(holder) && !self.symbol_is_borrowed(owner) {
                return Err(self.error(
                    TypecheckErrorKind::Ownership,
                    self.dangling_store(owner, holder),
                    node,
                    loan,
                    "borrow created here",
                ));
            }
        }
        if matches!(overwrite, Overwrite::Nothing | Overwrite::Field(_)) {
            let behind: Vec<SymbolId> = state
                .held
                .get(&holder)
                .into_iter()
                .flatten()
                .filter(|loan| loan.mutable && loan.owner != Some(holder))
                .filter_map(|loan| loan.owner)
                .collect();
            if self.symbol_is_borrowed(holder) {
                for owner in behind {
                    self.store(state, owner, loans.clone(), Overwrite::Nothing, node)?;
                }
            }
        }
        let held = state.held.entry(holder).or_default();
        match overwrite {
            Overwrite::All => held.clear(),
            Overwrite::Field(field) => held.retain(|loan| loan.field.as_deref() != Some(field)),
            Overwrite::Nothing => {}
        }
        add_loans(held, loans);
        if held.is_empty() {
            state.held.remove(&holder);
        }
        Ok(())
    }

    /// Remember which parameters end up holding loans of other ones.
    fn record_store(&self, holder: SymbolId, loans: &Loans) {
        let Some(routine) = self.current.filter(|_| self.frame_of(holder) == Some(0)) else {
            return;
        };
        for owner in loans.iter().filter_map(|loan| loan.owner) {
            if owner != holder && self.frame_of(owner) == Some(0) {
                let pair = (self.name(holder).to_string(), self.name(owner).to_string());
                self.stores
                    .borrow_mut()
                    .kept
                    .insert((routine, pair.0, pair.1));
            }
        }
    }

    /// Whether a value of a type has no room for a borrow.
    fn holds_no_borrow(&self, type_id: CheckedTypeId) -> bool {
        let inner = self.borrowed(type_id).map_or(type_id, |(inner, _)| inner);
        let reach = self.reach(inner, true);
        !reach.opaque && reach.types.is_empty()
    }

    /// Whether a routine is known not to keep one argument in another.
    fn leaves_apart(&self, callee: Option<SymbolId>, sink: &Operand, given: &Operand) -> bool {
        let (Some(callee), Some(into), Some(from)) = (callee, &sink.param, &given.param) else {
            return false;
        };
        let stores = self.stores.borrow();
        let is_known = stores
            .known
            .get(&callee)
            .is_some_and(|params| params.contains(into) && params.contains(from));
        let is_plain = given
            .slot
            .is_some_and(|slot| self.borrowed(slot).is_some() && self.holds_no_borrow(slot))
            && given.loans.iter().all(|loan| {
                loan.owner_type
                    .is_some_and(|owner| self.holds_no_borrow(owner))
            });
        is_known && is_plain && !stores.kept.contains(&(callee, into.clone(), from.clone()))
    }

    /// Drop loans whose owner has left scope, refusing one that is still used.
    fn settle(&self, state: &mut State, live: &Live<'_>, node: Option<&AstNode>) -> Checked<()> {
        state
            .held
            .retain(|holder, _| self.frame_of(*holder).is_some());
        let gone = |loan: &Loan| {
            loan.owner
                .is_some_and(|owner| self.frame_of(owner).is_none())
        };
        for (holder, loans) in &state.held {
            for loan in loans.iter().filter(|loan| gone(loan)) {
                let Some(owner) = loan.owner.filter(|owner| !self.symbol_is_borrowed(*owner))
                else {
                    continue;
                };
                if self.is_live(*holder, loan.field.as_deref(), live) {
                    let message = self.dangling_store(owner, *holder);
                    let error = match (loan.origin.clone(), node) {
                        (Some(origin), _) => TypecheckError::with_origin(
                            TypecheckErrorKind::Ownership,
                            message,
                            origin,
                        ),
                        (None, Some(node)) => self.error(
                            TypecheckErrorKind::Ownership,
                            message,
                            node,
                            loan,
                            "borrow created here",
                        ),
                        (None, None) => TypecheckError::new(TypecheckErrorKind::Ownership, message),
                    };
                    return Err(error);
                }
            }
        }
        for loans in state.held.values_mut() {
            loans.retain(|loan| !gone(loan));
        }
        state.held.retain(|_, loans| !loans.is_empty());
        Ok(())
    }

    // ---- Routines and scopes ------------------------------------------------

    fn routine(&mut self, node: &'a AstNode) -> Checked<()> {
        let (syntax_id, body) = match node {
            AstNode::FunDecl {
                syntax_id, body, ..
            }
            | AstNode::ProDecl {
                syntax_id, body, ..
            }
            | AstNode::AnonymousFun {
                syntax_id, body, ..
            }
            | AstNode::AnonymousPro {
                syntax_id, body, ..
            } => (*syntax_id, body),
            _ => return Ok(()),
        };
        let Some(scope) = syntax_id.and_then(|id| self.resolved.scope_for_syntax(id)) else {
            return Ok(());
        };
        if let Some((return_type, error_type)) =
            syntax_id.and_then(|id| self.typed.routine_exit_types(id))
        {
            self.return_type = return_type;
            self.error_type = error_type;
        }
        self.frames.push(Frame::default());
        let mut state = State::default();
        for symbol in self.resolved.symbols_in_scope(scope) {
            if !matches!(symbol.kind, SymbolKind::Parameter | SymbolKind::Capture) {
                continue;
            }
            self.declare(symbol.id);
            // A borrowed parameter is a loan of the caller's owner, named here
            // by the parameter itself.
            if let Some((_, mutable)) = self
                .symbol_type(symbol.id)
                .and_then(|type_id| self.borrowed(type_id))
            {
                let loan = self.loan(symbol.id, Vec::new(), mutable, None);
                state.held.insert(symbol.id, vec![loan]);
            }
        }
        self.block(
            body,
            Vec::new(),
            None,
            Want::Nothing,
            &mut state,
            &Live::end(),
        )?;
        Ok(())
    }

    fn loan(
        &self,
        owner: SymbolId,
        place: Vec<String>,
        mutable: bool,
        origin: Option<SyntaxOrigin>,
    ) -> Loan {
        Loan {
            owner: Some(owner),
            owner_type: self.symbol_type(owner),
            mutable,
            place,
            field: None,
            origin,
        }
    }

    /// Walk a scope that starts with `binders`, and return its value's loans.
    fn block(
        &mut self,
        body: &'a [AstNode],
        binders: Vec<(SymbolId, Loans)>,
        expected: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        self.frames.push(Frame::default());
        for (symbol, loans) in binders {
            self.declare(symbol);
            let loans = self.keep(loans, self.symbol_type(symbol));
            if !loans.is_empty() {
                state.held.insert(symbol, untagged(loans));
            }
        }
        let mut result = Loans::new();
        for (index, statement) in body.iter().enumerate() {
            if state.dead {
                break;
            }
            let last = index + 1 == body.len();
            let outer = self.statement.replace(statement);
            let rest = Live {
                rest: Rest::Body(&body[index + 1..]),
                next: Some(live),
            };
            let (wanted, slot) = if last {
                (want, expected)
            } else {
                (Want::Nothing, None)
            };
            result = self.eval(statement, slot, wanted, state, &rest)?;
            self.statement = outer;
        }
        if want == Want::Nothing || state.dead {
            result.clear();
        }
        self.close_scope(body.last(), &result, state, live)?;
        Ok(result)
    }

    /// Run deferred blocks, then refuse loans the closing scope leaves behind.
    fn close_scope(
        &mut self,
        node: Option<&'a AstNode>,
        result: &Loans,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        while let Some(block) = self
            .frames
            .last_mut()
            .and_then(|frame| frame.deferred.pop())
        {
            if let AstNode::Dfr { body, .. } | AstNode::Edf { body, .. } = block {
                let mut replay = state.clone();
                replay.dead = false;
                self.block(body, Vec::new(), None, Want::Nothing, &mut replay, live)?;
                if !state.dead {
                    *state = State::join(vec![std::mem::take(state), replay]);
                }
            }
        }
        let Some(frame) = self.frames.last() else {
            return Ok(());
        };
        for loan in result {
            let local = loan
                .owner
                .filter(|owner| frame.symbols.contains(owner) && !self.symbol_is_borrowed(*owner));
            if let (Some(owner), Some(node)) = (local, node) {
                let message = format!(
                    "cannot yield a borrow of the owned local '{}'; the borrow would dangle after its scope ends",
                    self.name(owner)
                );
                return Err(self.error(
                    TypecheckErrorKind::Ownership,
                    message,
                    node,
                    loan,
                    "borrow created here",
                ));
            }
        }
        // Bindings finalize in reverse declaration order, so a finalizer may
        // only reach owners declared before its value.
        for (index, holder) in frame.symbols.iter().enumerate() {
            if !self.finalized(*holder) {
                continue;
            }
            for loan in state.held.get(holder).into_iter().flatten() {
                let later = loan
                    .owner
                    .filter(|owner| frame.symbols[index + 1..].contains(owner));
                if let (Some(owner), Some(node)) = (later, node) {
                    return Err(self.error(
                        TypecheckErrorKind::Ownership,
                        self.dangling_store(owner, *holder),
                        node,
                        loan,
                        "borrow created here",
                    ));
                }
            }
        }
        self.frames.pop();
        self.settle(state, live, node)
    }

    /// Refuse a value that carries a loan of a local out of the routine.
    fn check_exit(&self, exit: Exit, loans: &Loans, node: &AstNode) -> Checked<()> {
        let (verb, ends, slot) = match exit {
            Exit::Return => ("return", "returns", self.return_type),
            Exit::Report => ("report", "reports", self.error_type),
        };
        for loan in loans
            .iter()
            .filter(|loan| slot.is_none_or(|slot| self.can_hold(slot, loan)))
        {
            let message = match loan.owner {
                None => format!(
                    "cannot {verb} a borrow of a temporary value; the borrow would dangle after the routine {ends}"
                ),
                Some(owner) if self.symbol_is_borrowed(owner) => {
                    let expected = slot.and_then(|slot| self.lifetime(slot));
                    let actual = self
                        .symbol_type(owner)
                        .and_then(|type_id| self.lifetime(type_id));
                    let Some(expected) = expected.filter(|expected| {
                        self.frame_of(owner) == Some(0) && actual != Some(*expected)
                    }) else {
                        continue;
                    };
                    format!(
                        "cannot {verb} a borrow from '{}' (lifetime '{}') as lifetime '{expected}'",
                        self.name(owner),
                        actual.unwrap_or("anonymous")
                    )
                }
                Some(owner) => format!(
                    "cannot {verb} a borrow of the owned local '{}'; the borrow would dangle after the routine {ends}",
                    self.name(owner)
                ),
            };
            return Err(self.error(
                TypecheckErrorKind::Ownership,
                message,
                node,
                loan,
                "borrow created here",
            ));
        }
        Ok(())
    }

    // ---- Expressions --------------------------------------------------------

    /// Whether `node` fills a borrowed slot without being a borrow itself, so
    /// that the value is lent implicitly.
    fn lends_implicitly(&self, node: &AstNode) -> bool {
        match strip_comments(node) {
            AstNode::Literal(literal) => !matches!(literal, Literal::Nil),
            AstNode::RecordInit { .. } | AstNode::ContainerLiteral { .. } => true,
            other => self.type_of(other).is_some_and(|type_id| {
                self.expected_borrow(type_id).is_none()
                    && type_id != self.typed.builtin_types().never
                    && !self.reach(type_id, true).opaque
            }),
        }
    }

    /// The loans of `node`'s value. `expected` is the type of its slot.
    fn eval(
        &mut self,
        node: &'a AstNode,
        expected: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        fol_stack::maybe_grow(256 * 1024, 4 * 1024 * 1024, || {
            self.eval_node(node, expected, want, state, live)
        })
    }

    fn eval_node(
        &mut self,
        node: &'a AstNode,
        expected: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let node = strip_comments(node);
        if let Some(mutable) = expected.and_then(|slot| self.expected_borrow(slot)) {
            if !is_borrow(node) && self.lends_implicitly(node) {
                return self.borrow(node, node, mutable, state, live);
            }
        }
        match node {
            AstNode::Identifier { .. } => self.read_binding(node, want, state, live),
            AstNode::FieldAccess { object, field } => {
                let loans = match self.field_root(node) {
                    Some(symbol) => {
                        let place = (symbol, &place_fields(node)[..]);
                        self.access(state, live, place, Access::Read, node)?;
                        self.field_loans(object, field, symbol, state)
                    }
                    None => self.eval(object, None, Want::Read, state, live)?,
                };
                let type_id = self.type_of(node);
                self.take_place(node, type_id, want, state, live)?;
                Ok(untagged(self.keep(loans, type_id)))
            }
            AstNode::IndexAccess { container, index } => {
                let loans = self.eval(container, None, Want::Read, state, live)?;
                self.eval(index, None, Want::Read, state, live)?;
                Ok(untagged(self.keep(loans, self.type_of(node))))
            }
            AstNode::SliceAccess {
                container,
                start,
                end,
                ..
            } => {
                let loans = self.eval(container, None, Want::Read, state, live)?;
                for bound in [start, end].into_iter().flatten() {
                    self.eval(bound, None, Want::Read, state, live)?;
                }
                Ok(loans)
            }
            AstNode::PatternAccess {
                container,
                patterns,
            } => {
                let loans = self.eval(container, None, Want::Read, state, live)?;
                for pattern in patterns {
                    self.eval(pattern, None, Want::Read, state, live)?;
                }
                Ok(untagged(self.keep(loans, self.type_of(node))))
            }
            AstNode::ChannelAccess { channel, .. } => {
                self.eval(channel, None, Want::Read, state, live)
            }
            AstNode::OwnershipOp {
                options, operand, ..
            } => self.eval_ownership(node, options, operand, state, live),
            AstNode::UnaryOp { op, operand } => match op {
                UnaryOperator::GiveBack => {
                    if let Some(symbol) = self.local_symbol(operand) {
                        state.held.remove(&symbol);
                    }
                    Ok(Loans::new())
                }
                UnaryOperator::Neg | UnaryOperator::Not => {
                    self.eval(operand, None, Want::Read, state, live)?;
                    Ok(Loans::new())
                }
                UnaryOperator::Ref | UnaryOperator::Unwrap => {
                    let loans = self.eval(operand, None, Want::Take, state, live)?;
                    Ok(untagged(self.keep(loans, self.type_of(node))))
                }
                UnaryOperator::Deref => {
                    let loans = self.eval(operand, None, Want::Read, state, live)?;
                    Ok(untagged(self.keep(loans, self.type_of(node))))
                }
            },
            AstNode::BinaryOp { op, left, right } => {
                self.eval_binary(op, left, right, expected, want, state, live)
            }
            AstNode::RecordInit { fields, .. } => {
                let slots = match expected.and_then(|slot| self.literal_slot(slot)) {
                    Some(CheckedType::Record { fields }) => Some(fields),
                    _ => None,
                };
                let values = fields
                    .iter()
                    .map(|field| {
                        let slot = slots.and_then(|slots| slots.get(&field.name)).copied();
                        (&field.value, slot, Some(field.name.as_str()))
                    })
                    .collect();
                self.eval_parts(values, state, live)
            }
            AstNode::ContainerLiteral { elements, .. } => {
                self.eval_container(elements, expected, state, live)
            }
            AstNode::NamedArgument { value, .. }
            | AstNode::Unpack { value }
            | AstNode::Yield { value } => self.eval(value, expected, want, state, live),
            AstNode::FunctionCall { .. }
            | AstNode::QualifiedFunctionCall { .. }
            | AstNode::MethodCall { .. } => {
                let loans = self.eval_call(node, state, live)?;
                Ok(untagged(self.keep(loans, self.type_of(node))))
            }
            AstNode::Invoke { callee, args } => {
                let mut loans = self.eval(callee, None, Want::Read, state, live)?;
                let signature = self
                    .type_of(callee)
                    .and_then(|type_id| self.routine_type(type_id));
                let values = self.eval_arguments(None, args, signature, None, state, live)?;
                add_loans(&mut loans, values);
                Ok(untagged(loans))
            }
            AstNode::AnonymousFun { captures, .. } | AstNode::AnonymousPro { captures, .. } => {
                self.eval_captures(node, captures, state, live)
            }
            AstNode::Spawn { task, detached } => {
                let loans = self.eval(task, None, Want::Nothing, state, live)?;
                let escaping = loans.iter().find(|loan| {
                    loan.owner
                        .is_none_or(|owner| !self.symbol_is_borrowed(owner))
                });
                if let (true, Some(loan)) = (*detached, escaping) {
                    return Err(self.error(
                        TypecheckErrorKind::Ownership,
                        "a detached task cannot hold a borrow; the borrow would dangle after the routine returns"
                            .to_string(),
                        node,
                        loan,
                        "borrow created here",
                    ));
                }
                if let Some(frame) = self.frames.last_mut() {
                    frame.tasks.push(loans);
                }
                Ok(Loans::new())
            }
            AstNode::Block { statements, .. } => {
                self.block(statements, Vec::new(), expected, want, state, live)
            }
            AstNode::When {
                expr,
                cases,
                default,
            } => self.eval_when(expr, cases, default.as_deref(), expected, want, state, live),
            AstNode::Select { arms, default, .. } => {
                let mut paths = Vec::new();
                for arm in arms {
                    let loans = self.eval(&arm.channel, None, Want::Read, state, live)?;
                    let binder = self.scope_binder(arm.binding_syntax_id, &arm.binding);
                    let mut path = state.clone();
                    let binders = binder.map(|symbol| (symbol, loans)).into_iter().collect();
                    self.block(&arm.body, binders, None, Want::Nothing, &mut path, live)?;
                    paths.push(path);
                }
                let mut path = state.clone();
                if let Some(body) = default {
                    self.block(body, Vec::new(), None, Want::Nothing, &mut path, live)?;
                }
                paths.push(path);
                *state = State::join(paths);
                Ok(Loans::new())
            }
            AstNode::Loop {
                syntax_id,
                condition,
                body,
                ..
            } => {
                self.eval_loop(*syntax_id, condition, body, state, live)?;
                Ok(Loans::new())
            }
            AstNode::VarDecl {
                name,
                value,
                syntax_id,
                ..
            }
            | AstNode::LabDecl {
                name,
                value,
                syntax_id,
                ..
            } => {
                let symbol = self.binding(name, *syntax_id);
                let slot = symbol.and_then(|symbol| self.symbol_type(symbol));
                let loans = match value {
                    Some(value) => self.eval(value, slot, Want::Take, state, live)?,
                    None => Loans::new(),
                };
                if let Some(symbol) = symbol {
                    self.declare(symbol);
                    if let Some(AstNode::ChannelAccess { channel, .. }) =
                        value.as_deref().map(strip_comments)
                    {
                        if let Some(channel) = self.root_symbol(channel) {
                            self.senders.insert(symbol, channel);
                        }
                    }
                    self.store(state, symbol, loans, Overwrite::All, node)?;
                }
                Ok(Loans::new())
            }
            AstNode::DestructureDecl { pattern, value, .. } => {
                let loans = self.eval(value, None, Want::Read, state, live)?;
                let parts = match pattern {
                    BindingPattern::Sequence(parts) => parts.as_slice(),
                    single => std::slice::from_ref(single),
                };
                for part in parts {
                    if let BindingPattern::Name(name, syntax_id) = part {
                        if let Some(symbol) = self.binding(name, *syntax_id) {
                            self.declare(symbol);
                            let loans = untagged(loans.clone());
                            self.store(state, symbol, loans, Overwrite::All, node)?;
                        }
                    }
                }
                Ok(Loans::new())
            }
            AstNode::Assignment { target, value } => {
                self.eval_assignment(target, value, state, live)?;
                Ok(Loans::new())
            }
            AstNode::Return { value, .. } => {
                if let Some(value) = value {
                    let loans =
                        self.eval(value, self.return_type, Want::Take, state, &Live::end())?;
                    self.check_exit(Exit::Return, &loans, value)?;
                }
                state.dead = true;
                Ok(Loans::new())
            }
            AstNode::Break => {
                if let Some(paths) = self.breaks.last_mut() {
                    paths.push(state.clone());
                }
                state.dead = true;
                Ok(Loans::new())
            }
            AstNode::Dfr { .. } | AstNode::Edf { .. } => {
                if let Some(frame) = self.frames.last_mut() {
                    frame.deferred.push(node);
                }
                Ok(Loans::new())
            }
            _ => Ok(Loans::new()),
        }
    }

    /// The local that a chain of nothing but fields starts from.
    fn field_root(&self, node: &AstNode) -> Option<SymbolId> {
        match strip_comments(node) {
            AstNode::FieldAccess { object, .. } => self.field_root(object),
            node => self.local_symbol(node),
        }
    }

    /// The loans that a field of a chain can hold.
    fn field_loans(&self, object: &AstNode, field: &str, root: SymbolId, state: &State) -> Loans {
        if let AstNode::FieldAccess {
            object: outer,
            field,
        } = strip_comments(object)
        {
            let loans = self.field_loans(outer, field, root, state);
            return untagged(self.keep(loans, self.type_of(object)));
        }
        let mut loans = state.held.get(&root).cloned().unwrap_or_default();
        loans.retain(|loan| loan.field.as_ref().is_none_or(|held| held == field));
        loans
    }

    fn read_binding(
        &mut self,
        node: &AstNode,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let Some(symbol) = self.local_symbol(node) else {
            return Ok(Loans::new());
        };
        let moves = want == Want::Take
            && self
                .symbol_type(symbol)
                .is_some_and(|type_id| ownership_moves_on_transfer(self.typed, type_id));
        if moves {
            self.access(state, live, (symbol, &[]), Access::Move, node)?;
            return Ok(state.held.remove(&symbol).unwrap_or_default());
        }
        self.access(state, live, (symbol, &[]), Access::Read, node)?;
        Ok(state.held.get(&symbol).cloned().unwrap_or_default())
    }

    /// Check a move-only place that a transfer takes out of its owner.
    fn take_place(
        &self,
        node: &AstNode,
        type_id: Option<CheckedTypeId>,
        want: Want,
        state: &State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let moves = want == Want::Take
            && type_id.is_some_and(|type_id| ownership_moves_on_transfer(self.typed, type_id));
        match self.root_symbol(node).filter(|_| moves) {
            Some(root) => {
                let place = (root, &place_fields(node)[..]);
                self.access(state, live, place, Access::Write, node)
            }
            None => Ok(()),
        }
    }

    /// Lend `place`. The loans of a place read through a borrow come along.
    fn borrow(
        &mut self,
        node: &'a AstNode,
        place: &'a AstNode,
        mutable: bool,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let origin = self.origin(node);
        let Some(root) = place_root(place) else {
            let owner_type = self.type_of(place);
            let mut loans = self.eval(place, None, Want::Take, state, live)?;
            let reborrow = owner_type
                .is_some_and(|type_id| self.expected_borrow(type_id).is_some())
                || is_borrow(place);
            if !reborrow {
                loans.push(Loan {
                    owner: None,
                    owner_type,
                    mutable,
                    place: Vec::new(),
                    field: None,
                    origin,
                });
            }
            return Ok(untagged(loans));
        };
        let Some(symbol) = self.local_symbol(root) else {
            return self.eval(place, None, Want::Read, state, live);
        };
        let fields = place_fields(place);
        let access = Access::Borrow { mutable };
        self.access(state, live, (symbol, &fields), access, node)?;
        let mut loans = match strip_comments(place) {
            AstNode::Identifier { .. } => state.held.get(&symbol).cloned().unwrap_or_default(),
            _ => self.eval(place, None, Want::Read, state, live)?,
        };
        loans.push(self.loan(symbol, fields, mutable, origin));
        Ok(untagged(loans))
    }

    fn eval_ownership(
        &mut self,
        node: &'a AstNode,
        options: &[OwnershipOption],
        operand: &'a AstNode,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let has = |option| options.contains(&option);
        if has(OwnershipOption::Borrow) {
            return self.borrow(node, operand, has(OwnershipOption::Mutable), state, live);
        }
        let consumes = has(OwnershipOption::Move) || has(OwnershipOption::Finalize);
        if !consumes {
            return self.eval(operand, None, Want::Read, state, live);
        }
        let loans = match (self.local_symbol(operand), self.root_symbol(operand)) {
            (Some(symbol), _) => {
                self.access(state, live, (symbol, &[]), Access::Move, node)?;
                state.held.remove(&symbol).unwrap_or_default()
            }
            (None, Some(root)) => {
                let place = (root, &place_fields(operand)[..]);
                self.access(state, live, place, Access::Write, node)?;
                self.eval(operand, None, Want::Read, state, live)?
            }
            (None, None) => self.eval(operand, None, Want::Take, state, live)?,
        };
        Ok(if has(OwnershipOption::Finalize) {
            Loans::new()
        } else {
            loans
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_binary(
        &mut self,
        op: &BinaryOperator,
        left: &'a AstNode,
        right: &'a AstNode,
        expected: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let before_right = Live {
            rest: Rest::Nodes(vec![right]),
            next: Some(live),
        };
        match op {
            BinaryOperator::Pipe => {
                let mut loans = self.eval(left, None, Want::Take, state, &before_right)?;
                self.temporaries.push(loans.clone());
                let outcome = self.eval(right, None, Want::Read, state, live);
                self.temporaries.pop();
                add_loans(&mut loans, outcome?);
                if let Some(channel) = self.root_symbol(right) {
                    let sent = untagged(loans.clone());
                    self.store(state, channel, sent, Overwrite::Nothing, left)?;
                }
                Ok(loans)
            }
            BinaryOperator::PipeOr => {
                let mut loans = self.eval(left, None, Want::Take, state, &before_right)?;
                let mut fallback = state.clone();
                let other = match strip_comments(right) {
                    AstNode::PipeOrHandler {
                        syntax_id,
                        binding,
                        binding_syntax_id,
                        body,
                    } => {
                        let binder = self
                            .scope_binder(*binding_syntax_id, binding)
                            .or_else(|| self.scope_binder(*syntax_id, binding));
                        let binders = binder
                            .map(|symbol| (symbol, loans.clone()))
                            .into_iter()
                            .collect();
                        self.block(body, binders, expected, want, &mut fallback, live)?
                    }
                    value => self.eval(value, expected, want, &mut fallback, live)?,
                };
                add_loans(&mut loans, other);
                *state = State::join(vec![std::mem::take(state), fallback]);
                Ok(loans)
            }
            BinaryOperator::And | BinaryOperator::Or => {
                self.eval(left, None, Want::Read, state, &before_right)?;
                let mut other = state.clone();
                self.eval(right, None, Want::Read, &mut other, live)?;
                *state = State::join(vec![std::mem::take(state), other]);
                Ok(Loans::new())
            }
            _ => {
                let mut loans = self.eval(left, None, Want::Read, state, &before_right)?;
                self.temporaries.push(loans.clone());
                let other = self.eval(right, None, Want::Read, state, live);
                self.temporaries.pop();
                add_loans(&mut loans, other?);
                let combines = matches!(op, BinaryOperator::Add);
                Ok(if combines { loans } else { Loans::new() })
            }
        }
    }

    /// The structural type a literal fills, below shells and borrows.
    fn literal_slot(&self, slot: CheckedTypeId) -> Option<&'a CheckedType> {
        match self.apparent(slot)? {
            CheckedType::Optional { inner } | CheckedType::Error { inner: Some(inner) } => {
                self.literal_slot(*inner)
            }
            other => Some(other),
        }
    }

    /// Evaluate the parts of one aggregate; earlier parts stay lent meanwhile.
    fn eval_parts(
        &mut self,
        parts: Vec<(&'a AstNode, Option<CheckedTypeId>, Option<&'a str>)>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let depth = self.temporaries.len();
        let mut loans = Loans::new();
        for (index, (part, slot, field)) in parts.iter().enumerate() {
            let rest = Live {
                rest: Rest::Nodes(parts[index + 1..].iter().map(|part| part.0).collect()),
                next: Some(live),
            };
            let value = self.eval(part, *slot, Want::Take, state, &rest);
            let mut value = match value {
                Ok(value) => self.keep(value, *slot),
                Err(error) => {
                    self.temporaries.truncate(depth);
                    return Err(error);
                }
            };
            for loan in &mut value {
                loan.field = field.map(str::to_string);
            }
            if !value.is_empty() {
                self.temporaries.push(value.clone());
                add_loans(&mut loans, value);
            }
        }
        self.temporaries.truncate(depth);
        Ok(loans)
    }

    fn eval_container(
        &mut self,
        elements: &'a [AstNode],
        expected: Option<CheckedTypeId>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let slot = expected.and_then(|slot| self.literal_slot(slot));
        let mut parts = Vec::with_capacity(elements.len());
        for (index, element) in elements.iter().enumerate() {
            let element = strip_comments(element);
            match (slot, element) {
                (
                    Some(CheckedType::Map {
                        key_type,
                        value_type,
                    }),
                    AstNode::ContainerLiteral { elements, .. },
                ) => {
                    let slots = [Some(*key_type), Some(*value_type)];
                    parts.extend(
                        elements
                            .iter()
                            .zip(slots)
                            .map(|(part, slot)| (part, slot, None)),
                    );
                }
                (
                    Some(
                        CheckedType::Array { element_type, .. }
                        | CheckedType::Vector { element_type }
                        | CheckedType::Sequence { element_type },
                    ),
                    _,
                ) => parts.push((element, Some(*element_type), None)),
                (Some(CheckedType::Set { member_types }), _) => {
                    let member = member_types.get(index).or_else(|| member_types.first());
                    parts.push((element, member.copied(), None));
                }
                _ => parts.push((element, None, None)),
            }
        }
        self.eval_parts(parts, state, live)
    }

    /// The loans a routine value keeps in its environment.
    fn eval_captures(
        &mut self,
        node: &AstNode,
        captures: &[RoutineCapture],
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let mut loans = Loans::new();
        for capture in captures {
            let (Some(symbol), Some(operation)) =
                (self.named_local(&capture.name), capture.operation)
            else {
                continue;
            };
            let held = state.held.get(&symbol).cloned().unwrap_or_default();
            match operation {
                OwnershipOption::Move => {
                    self.access(state, live, (symbol, &[]), Access::Move, node)?;
                    state.held.remove(&symbol);
                }
                OwnershipOption::Borrow => {
                    let mutable = capture.mutable;
                    let access = Access::Borrow { mutable };
                    self.access(state, live, (symbol, &[]), access, node)?;
                    loans.push(self.loan(symbol, Vec::new(), mutable, self.origin(node)));
                }
                _ => self.access(state, live, (symbol, &[]), Access::Read, node)?,
            }
            add_loans(&mut loans, untagged(held));
        }
        Ok(loans)
    }

    // ---- Calls --------------------------------------------------------------

    fn routine_type(&self, type_id: CheckedTypeId) -> Option<&'a RoutineType> {
        match self.apparent(type_id)? {
            CheckedType::Routine(signature) => Some(signature),
            _ => None,
        }
    }

    fn eval_call(
        &mut self,
        node: &'a AstNode,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let syntax_id = Self::call_syntax(node);
        let signature = syntax_id.and_then(|id| self.typed.call_signature(id));
        match node {
            AstNode::FunctionCall { name, args, .. } if name == "report" => {
                for arg in args {
                    let loans = self.eval(arg, self.error_type, Want::Take, state, &Live::end())?;
                    self.check_exit(Exit::Report, &loans, arg)?;
                }
                state.dead = true;
                Ok(Loans::new())
            }
            AstNode::FunctionCall {
                name,
                args,
                surface,
                ..
            } => {
                if !matches!(surface, CallSurface::Plain) || name == "panic" {
                    let mut loans = Loans::new();
                    for arg in args {
                        let value = self.eval(arg, None, Want::Read, state, live)?;
                        add_loans(&mut loans, value);
                    }
                    state.dead = state.dead || name == "panic";
                    return Ok(loans);
                }
                let callee =
                    syntax_id.and_then(|id| self.reference(id, ReferenceKind::FunctionCall));
                let signature = signature.or_else(|| {
                    callee
                        .and_then(|symbol| self.symbol_type(symbol))
                        .and_then(|type_id| self.routine_type(type_id))
                });
                let mut loans = self.eval_arguments(callee, args, signature, None, state, live)?;
                if let Some(local) = callee.filter(|symbol| self.frame_of(*symbol).is_some()) {
                    self.access(state, live, (local, &[]), Access::Read, node)?;
                    let environment = state.held.get(&local).cloned().unwrap_or_default();
                    add_loans(&mut loans, environment);
                }
                Ok(loans)
            }
            AstNode::QualifiedFunctionCall { path, args, .. } => {
                let variant = path.segments.last().map(String::as_str);
                self.eval_constructed(node, variant, args, signature, state, live)
            }
            AstNode::MethodCall {
                object,
                method,
                args,
                ..
            } => {
                let target = syntax_id.and_then(|id| self.typed.method_call_target(id));
                if let Some(target) = target {
                    let receiver_type = self
                        .typed
                        .typed_symbol(target)
                        .and_then(|symbol| symbol.receiver_type);
                    let constraint =
                        syntax_id.is_some_and(|id| self.typed.is_constraint_call_site(id));
                    let receiver = Receiver {
                        object,
                        method,
                        type_id: receiver_type,
                        consumed: !constraint,
                    };
                    return self.eval_arguments(
                        Some(target),
                        args,
                        signature,
                        Some(receiver),
                        state,
                        live,
                    );
                }
                if self.type_of(object).is_none() && place_root(object).is_some() {
                    return self.eval_constructed(node, Some(method), args, signature, state, live);
                }
                self.eval_builtin_method(node, object, method, args, state, live)
            }
            _ => Ok(Loans::new()),
        }
    }

    /// A call that may build an entry variant around its single payload.
    fn eval_constructed(
        &mut self,
        node: &'a AstNode,
        variant: Option<&str>,
        args: &'a [AstNode],
        signature: Option<&RoutineType>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let payload = match self
            .type_of(node)
            .and_then(|type_id| self.apparent(type_id))
        {
            Some(CheckedType::Entry { variants }) if signature.is_none() => {
                variant.and_then(|variant| variants.get(variant).copied().flatten())
            }
            _ => None,
        };
        match payload {
            Some(payload) => {
                let parts = args.iter().map(|arg| (arg, Some(payload), None)).collect();
                self.eval_parts(parts, state, live)
            }
            None => {
                let callee = Self::call_syntax(node)
                    .and_then(|id| self.reference(id, ReferenceKind::QualifiedFunctionCall));
                self.eval_arguments(callee, args, signature, None, state, live)
            }
        }
    }

    /// A container, channel, or mutex method; mutators store their arguments.
    fn eval_builtin_method(
        &mut self,
        node: &'a AstNode,
        object: &'a AstNode,
        method: &'a str,
        args: &'a [AstNode],
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let slots = self
            .type_of(object)
            .and_then(|type_id| self.apparent(type_id))
            .map(|container| container_method_params(container, method))
            .unwrap_or_default();
        let parts = args
            .iter()
            .enumerate()
            .map(|(index, arg)| (arg, slots.get(index).copied().flatten(), None))
            .collect();
        let stored = self.eval_parts(parts, state, live)?;
        let Some(root) = self
            .root_symbol(object)
            .filter(|_| mutating_container_method(method))
        else {
            let mut loans = self.eval(object, None, Want::Read, state, live)?;
            add_loans(&mut loans, stored);
            return Ok(loans);
        };
        let access = Access::Receiver {
            method,
            mutable: true,
        };
        self.temporaries.push(stored.clone());
        let place = (root, &place_fields(object)[..]);
        let conflict = self.access(state, live, place, access, node);
        self.temporaries.pop();
        conflict?;
        let loans = state.held.get(&root).cloned().unwrap_or_default();
        let overwrite = if method == "clear" && identifier_name(object).is_some() {
            Overwrite::All
        } else {
            Overwrite::Nothing
        };
        if !self.symbol_is_borrowed(root) || !stored.is_empty() {
            self.store(state, root, stored, overwrite, node)?;
        }
        Ok(loans)
    }

    /// The parameter type each argument fills.
    fn argument_slot(
        &self,
        signature: Option<&RoutineType>,
        index: usize,
        arg: &AstNode,
    ) -> Option<CheckedTypeId> {
        let signature = signature?;
        if let AstNode::NamedArgument { name, .. } = strip_comments(arg) {
            let position = signature
                .param_names
                .iter()
                .position(|param| param == name)?;
            return signature.params.get(position).copied();
        }
        match signature.variadic_index.filter(|first| index >= *first) {
            Some(first) => {
                let rest = *signature.params.get(first)?;
                match self.typed.type_table().get(rest) {
                    Some(CheckedType::Sequence { element_type })
                        if !matches!(strip_comments(arg), AstNode::Unpack { .. }) =>
                    {
                        Some(*element_type)
                    }
                    _ => Some(rest),
                }
            }
            None => signature.params.get(index).copied(),
        }
    }

    /// The parameter that a single argument fills alone.
    fn argument_param(
        signature: Option<&RoutineType>,
        index: usize,
        arg: &AstNode,
    ) -> Option<String> {
        let signature = signature?;
        if let AstNode::NamedArgument { name, .. } = strip_comments(arg) {
            return Some(name.clone());
        }
        let is_single = signature.variadic_index.is_none_or(|first| index < first);
        signature
            .param_names
            .get(index)
            .filter(|_| is_single)
            .cloned()
    }

    /// Evaluate a call's operands, let every mutable loan among them receive
    /// what the callee may store there, and return what its result may hold.
    fn eval_arguments(
        &mut self,
        callee: Option<SymbolId>,
        args: &'a [AstNode],
        signature: Option<&RoutineType>,
        receiver: Option<Receiver<'a>>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let depth = self.temporaries.len();
        let mut operands: Vec<Operand> = Vec::new();
        let outcome = (|| {
            for (index, arg) in args.iter().enumerate() {
                let mut later: Vec<&AstNode> = args[index + 1..].iter().collect();
                later.extend(receiver.as_ref().map(|receiver| receiver.object));
                let rest = Live {
                    rest: Rest::Nodes(later),
                    next: Some(live),
                };
                let slot = self.argument_slot(signature, index, arg);
                let loans = self.eval(arg, slot, Want::Take, state, &rest)?;
                let loans = self.keep(loans, slot);
                let value = match strip_comments(arg) {
                    AstNode::NamedArgument { value, .. } => value,
                    _ => arg,
                };
                let lent = ownership(value).map_or(value, |(_, operand)| operand);
                self.temporaries.push(loans.clone());
                operands.push(Operand {
                    root: self.root_symbol(lent),
                    slot,
                    loans,
                    param: Self::argument_param(signature, index, arg),
                });
            }
            if let Some(receiver) = &receiver {
                let loans = self.eval_receiver(receiver, state, live)?;
                let lent = ownership(receiver.object).map_or(receiver.object, |(_, place)| place);
                operands.push(Operand {
                    root: self.root_symbol(lent),
                    slot: receiver.type_id,
                    loans,
                    param: None,
                });
            }
            Ok(())
        })();
        self.temporaries.truncate(depth);
        outcome?;

        for index in 0..operands.len() {
            let (Some(root), Some((inner, true))) = (
                operands[index].root,
                operands[index].slot.and_then(|slot| self.borrowed(slot)),
            ) else {
                continue;
            };
            let mut stored = Loans::new();
            for (other, operand) in operands.iter().enumerate() {
                if other != index && !self.leaves_apart(callee, &operands[index], operand) {
                    add_loans(&mut stored, untagged(operand.loans.clone()));
                }
            }
            stored.retain(|loan| loan.owner != Some(root) && self.can_hold(inner, loan));
            if !stored.is_empty() {
                let node = args
                    .first()
                    .or(receiver.as_ref().map(|receiver| receiver.object));
                if let Some(node) = node {
                    self.store(state, root, stored, Overwrite::Nothing, node)?;
                }
            }
        }

        let lifetime = signature
            .and_then(|signature| signature.return_type)
            .and_then(|type_id| self.lifetime(type_id));
        let mut result = Loans::new();
        for Operand { slot, loans, .. } in operands {
            let tied = match (lifetime, slot) {
                (Some(lifetime), Some(slot)) if self.borrowed(slot).is_some() => {
                    self.lifetime(slot) == Some(lifetime)
                }
                _ => true,
            };
            if tied {
                add_loans(&mut result, loans);
            }
        }
        Ok(result)
    }

    fn eval_receiver(
        &mut self,
        receiver: &Receiver<'a>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let object = receiver.object;
        let lent = receiver.type_id.and_then(|type_id| self.borrowed(type_id));
        let Some((_, mutable)) = lent.filter(|_| !is_borrow(object)) else {
            let want = if receiver.consumed {
                Want::Take
            } else {
                Want::Read
            };
            return self.eval(object, None, want, state, live);
        };
        if let Some(root) = self.root_symbol(object) {
            let access = Access::Receiver {
                method: receiver.method,
                mutable,
            };
            let place = (root, &place_fields(object)[..]);
            self.access(state, live, place, access, object)?;
        }
        self.borrow(object, object, mutable, state, live)
    }

    // ---- Control flow -------------------------------------------------------

    /// The binder of a pattern such as `is(Shape::Round(r))` or `on(value)`.
    fn pattern_binder(&self, case: &WhenCase) -> Option<SymbolId> {
        let pattern = match case {
            WhenCase::On { channel, .. } => strip_comments(channel),
            WhenCase::Is { value, .. } => match strip_comments(value) {
                AstNode::QualifiedFunctionCall { args, .. }
                | AstNode::FunctionCall { args, .. }
                | AstNode::MethodCall { args, .. } => strip_comments(args.first()?),
                _ => return None,
            },
            _ => return None,
        };
        match pattern {
            AstNode::Identifier { name, syntax_id } => {
                self.resolved.scope_for_syntax((*syntax_id)?)?;
                self.scope_binder(*syntax_id, name)
            }
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn eval_when(
        &mut self,
        selector: &'a AstNode,
        cases: &'a [WhenCase],
        default: Option<&'a [AstNode]>,
        expected: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let bodies: Vec<&AstNode> = cases
            .iter()
            .flat_map(|case| case_parts(case).1)
            .chain(default.into_iter().flatten())
            .collect();
        let arms = Live {
            rest: Rest::Nodes(bodies),
            next: Some(live),
        };
        let selected = self.eval(selector, None, Want::Read, state, &arms)?;
        let mut result = Loans::new();
        let mut paths = Vec::new();
        for case in cases {
            let (condition, body) = case_parts(case);
            let binder = self.pattern_binder(case);
            if let (None, Some(condition)) = (binder, condition) {
                self.eval(condition, None, Want::Read, state, &arms)?;
            }
            let mut path = state.clone();
            let binders = binder
                .map(|symbol| (symbol, selected.clone()))
                .into_iter()
                .collect();
            let value = self.block(body, binders, expected, want, &mut path, live)?;
            add_loans(&mut result, value);
            paths.push(path);
        }
        let mut path = std::mem::take(state);
        if let Some(body) = default {
            let value = self.block(body, Vec::new(), expected, want, &mut path, live)?;
            add_loans(&mut result, value);
        }
        paths.push(path);
        *state = State::join(paths);
        Ok(result)
    }

    /// Walk a loop until the loans at its head stop growing.
    fn eval_loop(
        &mut self,
        syntax_id: Option<SyntaxNodeId>,
        condition: &'a LoopCondition,
        body: &'a [AstNode],
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let mut binder = None;
        if let LoopCondition::Iteration { var, iterable, .. } = condition {
            let loans = self.eval(iterable, None, Want::Read, state, live)?;
            binder = self
                .scope_binder(syntax_id, var)
                .map(|symbol| (symbol, untagged(loans)));
        }
        let endless = matches!(
            condition,
            LoopCondition::Condition(test)
                if matches!(strip_comments(test), AstNode::Literal(Literal::Boolean(true)))
        );
        let again = Live {
            rest: Rest::Loop {
                condition,
                body,
                depth: self.frames.len(),
            },
            next: Some(live),
        };
        let mut head = state.clone();
        let mut exits = loop {
            self.breaks.push(Vec::new());
            let mut current = head.clone();
            let test = match condition {
                LoopCondition::Condition(test) => Some(test.as_ref()),
                LoopCondition::Iteration { condition, .. } => condition.as_deref(),
            };
            if let Some(test) = test {
                let ahead = Live {
                    rest: Rest::Body(body),
                    next: Some(&again),
                };
                self.eval(test, None, Want::Read, &mut current, &ahead)?;
            }
            let mut exits = if endless {
                Vec::new()
            } else {
                vec![current.clone()]
            };
            let binders = binder.clone().into_iter().collect();
            self.block(body, binders, None, Want::Nothing, &mut current, &again)?;
            exits.extend(self.breaks.pop().unwrap_or_default());
            let next = State::join(vec![head.clone(), current]);
            if next.same_loans(&head) {
                break exits;
            }
            head = next;
        };
        for exit in &mut exits {
            self.settle(exit, live, body.last())?;
        }
        *state = State::join(exits);
        Ok(())
    }

    fn eval_assignment(
        &mut self,
        target: &'a AstNode,
        value: &'a AstNode,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let target = strip_comments(target);
        // Assigning to a mutable loan writes the value behind it.
        let slot = self.type_of(target).map(|slot| match self.borrowed(slot) {
            Some((inner, true)) if identifier_name(target).is_some() => inner,
            _ => slot,
        });
        let loans = self.eval(value, slot, Want::Take, state, live)?;
        let loans = self.keep(loans, slot);
        let mut place = target;
        while let AstNode::FieldAccess { object, .. }
        | AstNode::IndexAccess {
            container: object, ..
        } = place
        {
            if let AstNode::IndexAccess { index, .. } = place {
                self.eval(index, None, Want::Read, state, live)?;
            }
            place = strip_comments(object);
        }
        let Some(root) = self.root_symbol(target) else {
            return Ok(());
        };
        let through = self
            .symbol_type(root)
            .and_then(|type_id| self.borrowed(type_id));
        let whole = identifier_name(target).is_some();
        let (access, overwrite) = match (through, whole, direct_field(target)) {
            (Some((_, false)), true, _) => (None, Overwrite::All),
            (Some(_), _, _) => (Some(Access::Write), Overwrite::Nothing),
            (None, true, _) => (Some(Access::Replace), Overwrite::All),
            (None, false, Some(field)) => (Some(Access::Write), Overwrite::Field(field)),
            (None, false, None) => (Some(Access::Write), Overwrite::Nothing),
        };
        if let Some(access) = access {
            let place = (root, &place_fields(target)[..]);
            self.access(state, live, place, access, target)?;
        }
        self.store(state, root, loans, overwrite, target)
    }
}

/// The receiver operand of a routine method call.
struct Receiver<'a> {
    object: &'a AstNode,
    method: &'a str,
    type_id: Option<CheckedTypeId>,
    /// Whether an owned receiver is transferred to the callee.
    consumed: bool,
}
