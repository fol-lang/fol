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
//! - storing a loan of a temporary;
//! - writing through a read-only loan, or taking a mutable one out of it.
//!
//! A holder is live while a later statement, a deferred block, a loop back
//! edge, or its own finalizer can still reach the loan. A loan into the
//! contents of a borrowed binding names that binding as its owner: writing
//! through the binding conflicts with it, but the pointee outlives the routine.

use crate::exprs::bindings::ownership_moves_on_transfer;
use crate::exprs::containers::{container_method_params, mutating_container_method};
use crate::exprs::helpers::{
    apparent_type_id, is_plain_read, node_origin, only_reads, strip_comments, type_contains_fin,
    type_is_eventual,
};
use crate::types::RoutineType;
use crate::{
    BuiltinType, CheckedType, CheckedTypeId, PayloadHolder, TypecheckError, TypecheckErrorKind,
    TypedProgram,
};
use fol_parser::ast::{
    AstNode, BinaryOperator, BindingPattern, CallSurface, ChannelEndpoint, Literal, LoopCondition,
    OwnershipOption, ParsedSourceUnitKind, RoutineCapture, SyntaxNodeId, SyntaxOrigin,
    UnaryOperator, WhenCase,
};
use fol_parser::outline::BodyFacts;
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};
use fol_types::canonical_identifier_key;
use fol_types::tables::HashMap;
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

type Checked<T> = Result<T, TypecheckError>;

/// How the value behind a loan relates to the owner that the loan names.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Span {
    /// Storage of the owner itself is lent.
    Owner,
    /// The holder has a copy of a mutable borrow that the owner keeps.
    Copied,
    /// The holder can send into the channel that the owner is.
    Sender,
    /// The owner is a parameter that came with the borrow in it.
    Beyond,
}

/// A loan held by a value. An owner of `None` is a temporary.
#[derive(Clone)]
struct Loan {
    span: Span,
    owner: Option<SymbolId>,
    /// The type of the lent part.
    lent_type: Option<CheckedTypeId>,
    mutable: bool,
    /// The fields that lead from the owner to the lent part.
    place: Vec<String>,
    /// The record field of the holder that carries the loan, when known.
    field: Option<String>,
    origin: Option<SyntaxOrigin>,
}

impl Loan {
    fn same(&self, other: &Self) -> bool {
        self.span == other.span
            && self.owner == other.owner
            && self.mutable == other.mutable
            && self.place == other.place
            && self.field == other.field
    }

    /// Whether this is what makes `holder` a borrowed parameter.
    fn names(&self, holder: SymbolId) -> bool {
        self.owner == Some(holder) && self.origin.is_none()
    }

    /// Whether `owner` holds this loan already.
    fn rests_in(&self, owner: SymbolId) -> bool {
        self.owner == Some(owner) && (self.span != Span::Owner || self.names(owner))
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
    /// The arms of a `when`, of which the condition of the first may be over.
    Arms {
        cases: &'l [WhenCase],
        default: Option<&'l [AstNode]>,
        tested: bool,
    },
    /// The body of a loop whose condition is being checked.
    Round {
        condition: &'l LoopCondition,
        body: &'l [AstNode],
    },
    /// The way out of the innermost loop.
    Break,
    /// The back edge of a loop whose bindings live in frames from `depth` on.
    Loop {
        condition: &'l LoopCondition,
        body: &'l [AstNode],
        depth: usize,
    },
}

/// The ways out of some code on which a holder still has its loan.
#[derive(Clone, Copy, Default)]
struct Ways {
    /// On to the code behind it.
    on: bool,
    /// Out of the innermost loop.
    breaks: bool,
    /// Out of the routine.
    returns: bool,
}

impl Ways {
    const ON: Self = Ways {
        on: true,
        breaks: false,
        returns: false,
    };

    fn or(self, other: Self) -> Self {
        Ways {
            on: self.on || other.on,
            breaks: self.breaks || other.breaks,
            returns: self.returns || other.returns,
        }
    }

    /// These ways, where the one onwards leads through more code.
    fn then(self, next: Self) -> Self {
        Ways { on: false, ..self }.or(next)
    }
}

/// A search for what the code ahead does with the loan of one holder.
struct Search<'n, 'f> {
    holder: SymbolId,
    field: Option<&'f str>,
    /// The first statement that reaches the loan.
    used: Option<&'n AstNode>,
    /// Whether the search goes on after the first use.
    to_the_end: bool,
}

impl<'f> Search<'_, 'f> {
    fn new(holder: SymbolId, field: Option<&'f str>, to_the_end: bool) -> Self {
        Search {
            holder,
            field,
            used: None,
            to_the_end,
        }
    }

    fn is_over(&self) -> bool {
        self.used.is_some() && !self.to_the_end
    }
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

/// Where a store ends up.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Reached<'l> {
    /// In the holder itself.
    Holder,
    /// Also behind the mutable borrows it holds, in one field when it is known.
    Behind(Option<&'l str>),
}

/// The later use that keeps a held loan alive.
enum Use<'l> {
    Node(&'l AstNode),
    Deferred(&'l AstNode),
    Finalizer,
    Pending,
    /// The caller gets the holder back.
    Caller,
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

/// Which types a `Reach` collects.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Kind {
    /// The types behind borrows.
    Pointees,
    /// Every component, also behind borrows.
    Components,
    /// The components that a value stores itself.
    Stored,
    /// The components that a value stores itself or has a mutable borrow of.
    Exclusive,
}

type ReachCache = RefCell<BTreeMap<(Kind, CheckedTypeId), Rc<Reach>>>;

/// Whether a type carries a mutable borrow, and whether it carries a sender.
type CarryCache = RefCell<BTreeMap<CheckedTypeId, (bool, bool)>>;

/// What routines keep of the borrows that they are given.
#[derive(Default, PartialEq)]
struct Stores {
    /// A routine, the parameter that keeps a loan, and the one it comes from.
    kept: BTreeSet<(SymbolId, String, String)>,
    /// A routine and the parameter of a generic type that it lends its own
    /// values to.
    lent: BTreeSet<(SymbolId, String)>,
}

impl Stores {
    /// Adds what `found` has, and tells whether that was anything new.
    fn learn(&mut self, found: Stores) -> bool {
        let before = self.kept.len() + self.lent.len();
        self.kept.extend(found.kept);
        self.lent.extend(found.lent);
        before != self.kept.len() + self.lent.len()
    }
}

/// An argument of a call.
struct Operand<'a> {
    node: &'a AstNode,
    root: Option<SymbolId>,
    slot: Option<CheckedTypeId>,
    loans: Loans,
    /// The parameter that takes the argument, where it is a single one.
    param: Option<String>,
    /// Whether this is the receiver of a method that is known.
    receives: bool,
}

struct Analysis<'a> {
    typed: &'a TypedProgram,
    resolved: &'a ResolvedProgram,
    bindings: &'a BindingIndex<'a>,
    reached: &'a ReachCache,
    carried: &'a CarryCache,
    /// The parameters of each routine whose stores are all recorded.
    known: &'a BTreeMap<SymbolId, Vec<String>>,
    /// What the routines were found to keep in the round before.
    told: &'a Stores,
    /// What this round finds.
    found: RefCell<Stores>,
    /// The declared routine that is walked.
    current: Option<SymbolId>,
    frames: Vec<Frame<'a>>,
    /// Loans held by operands evaluated before the one being checked.
    temporaries: Vec<Loans>,
    /// Bindings that a closure captured as a read-only loan.
    observed: BTreeSet<SymbolId>,
    /// The frame count at the head of each open loop, and the states that
    /// leave it by `break`.
    breaks: Vec<(usize, Vec<State>)>,
    /// A value is on its way out of the routine.
    leaving: bool,
    return_type: Option<CheckedTypeId>,
    error_type: Option<CheckedTypeId>,
    statement: Option<&'a AstNode>,
}

type BindingKey<'a> = (Option<&'a str>, usize, usize, &'a str);
type BindingIndex<'a> = HashMap<BindingKey<'a>, SymbolId>;

fn binding_key<'a>(origin: &'a SyntaxOrigin, name: &'a str) -> BindingKey<'a> {
    (origin.file.as_deref(), origin.line, origin.column, name)
}

/// What the routine declared as `symbol` was found to do with loans.
fn body_facts(symbol: SymbolId, plain: bool, told: &Stores) -> BodyFacts {
    let kept = told.kept.range((symbol, String::new(), String::new())..);
    let kept = kept.take_while(|(routine, ..)| *routine == symbol);
    let lent = told.lent.range((symbol, String::new())..);
    let lent = lent.take_while(|(routine, _)| *routine == symbol);
    BodyFacts {
        plain,
        kept: kept
            .map(|(_, into, from)| (into.clone(), from.clone()))
            .collect(),
        lent: lent.map(|(_, open)| open.clone()).collect(),
    }
}

/// The facts about each declared routine by its declaration.
type FoundFacts = BTreeMap<SyntaxNodeId, BodyFacts>;

/// Check every routine of the program for loans that outlive their owners.
pub(crate) fn validate_loans(typed: &TypedProgram) -> (Vec<TypecheckError>, FoundFacts) {
    let resolved = typed.resolved();
    let mut bindings = BindingIndex::default();
    let mut declared = BindingIndex::default();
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
    let mut routines = Vec::new();
    for unit in &resolved.syntax().source_units {
        if unit.kind != ParsedSourceUnitKind::Build {
            for item in &unit.items {
                collect_routines(&item.node, &mut routines);
            }
        }
    }
    let mut routines: Vec<_> = routines
        .into_iter()
        .map(|node| (node, declared_routine(resolved, &declared, node)))
        .collect();
    let index = resolved.syntax_index();
    let left_out = |node: &AstNode| index.left_out(node.syntax_id()?);
    let known: BTreeMap<_, _> = routines
        .iter()
        .filter(|(node, _)| left_out(node).is_none_or(|facts| facts.plain))
        .filter_map(|&(node, symbol)| Some((symbol?, plain_parameters(node)?)))
        .collect();
    let mut told = Stores::default();
    for &(node, symbol) in &routines {
        let (Some(facts), Some(symbol)) = (left_out(node), symbol) else {
            continue;
        };
        let kept = facts.kept.iter().cloned();
        told.kept
            .extend(kept.map(|(into, from)| (symbol, into, from)));
        let lent = facts.lent.iter().cloned();
        told.lent.extend(lent.map(|open| (symbol, open)));
    }
    let declared: Vec<_> = routines
        .iter()
        .filter_map(|&(node, symbol)| Some((node.syntax_id()?, symbol?)))
        .collect();
    routines.retain(|(node, _)| left_out(node).is_none());
    // What a routine keeps can depend on the routines that it calls.
    loop {
        let caches = || (ReachCache::default(), CarryCache::default());
        let walk = |(reached, carried): &mut (ReachCache, CarryCache), (node, symbol)| {
            let mut analysis = Analysis {
                typed,
                resolved,
                bindings: &bindings,
                reached,
                carried,
                known: &known,
                told: &told,
                found: RefCell::default(),
                current: symbol,
                frames: Vec::new(),
                temporaries: Vec::new(),
                observed: BTreeSet::new(),
                breaks: Vec::new(),
                leaving: false,
                return_type: None,
                error_type: None,
                statement: None,
            };
            let error = analysis.routine(node).err();
            (error, analysis.found.into_inner())
        };
        let walked = fol_stack::map_parallel_with(routines.clone(), caches, walk);
        let mut errors = Vec::new();
        let mut learned = false;
        for (error, found) in walked {
            errors.extend(error);
            learned |= told.learn(found);
        }
        if !learned {
            let facts = declared
                .into_iter()
                .map(|(id, symbol)| (id, body_facts(symbol, known.contains_key(&symbol), &told)));
            return (errors, facts.collect());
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
    let (AstNode::FunDecl {
        params,
        receiver_type,
        ..
    }
    | AstNode::ProDecl {
        params,
        receiver_type,
        ..
    }) = node
    else {
        return None;
    };
    let names = params.iter().map(|param| param.name.clone());
    let names = names.chain(receiver_type.iter().map(|_| "self".to_string()));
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

/// Keep the loans that `led` finds a span for.
fn retain_led(loans: &mut Loans, led: impl Fn(&Loan) -> Option<Span>) {
    loans.retain_mut(|loan| {
        let span = led(loan);
        loan.span = span.unwrap_or(loan.span);
        span.is_some()
    });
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

/// The first field on the way from the root of a place to it.
fn first_field(node: &AstNode) -> Option<&str> {
    match strip_comments(node) {
        AstNode::FieldAccess { object, field } => match strip_comments(object) {
            AstNode::Identifier { .. } => Some(field),
            _ => first_field(object),
        },
        AstNode::IndexAccess { container, .. }
        | AstNode::SliceAccess { container, .. }
        | AstNode::PatternAccess { container, .. } => first_field(container),
        AstNode::OwnershipOp { operand, .. } | AstNode::UnaryOp { operand, .. } => {
            first_field(operand)
        }
        _ => None,
    }
}

/// The part of a place that its last step is taken from.
fn outer_place(node: &AstNode) -> Option<&AstNode> {
    match strip_comments(node) {
        AstNode::FieldAccess { object, .. } => Some(strip_comments(object)),
        AstNode::IndexAccess { container, .. }
        | AstNode::SliceAccess { container, .. }
        | AstNode::PatternAccess { container, .. } => Some(strip_comments(container)),
        AstNode::UnaryOp {
            op: UnaryOperator::Deref,
            operand,
        } => Some(strip_comments(operand)),
        _ => None,
    }
}

/// Whether a statement can leave the routine around it.
fn leaves_early(node: &AstNode) -> bool {
    let mut found = match node {
        AstNode::Return { .. } => true,
        AstNode::FunctionCall { name, .. } => name == "report",
        _ => false,
    };
    if !matches!(
        node,
        AstNode::AnonymousFun { .. } | AstNode::AnonymousPro { .. }
    ) {
        node.for_each_child(&mut |child| found = found || leaves_early(child));
    }
    found
}

/// How a message names a place.
fn place_text(node: &AstNode) -> String {
    match strip_comments(node) {
        AstNode::Identifier { name, .. } => name.clone(),
        AstNode::FieldAccess { object, field } => format!("{}.{field}", place_text(object)),
        AstNode::IndexAccess { container, .. } => format!("{}[..]", place_text(container)),
        AstNode::SliceAccess { container, .. } => format!("{}[..]", place_text(container)),
        AstNode::PatternAccess { container, .. } => format!("{}[]", place_text(container)),
        AstNode::OwnershipOp { operand, .. } | AstNode::UnaryOp { operand, .. } => {
            place_text(operand)
        }
        _ => "value".to_string(),
    }
}

/// What a loop checks before each round.
pub(crate) fn loop_test(condition: &LoopCondition) -> Option<&AstNode> {
    match condition {
        LoopCondition::Condition(test) => Some(test),
        LoopCondition::Iteration { condition, .. } => condition.as_deref(),
    }
}

pub(crate) fn case_parts(case: &WhenCase) -> (Option<&AstNode>, &[AstNode]) {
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

    /// Whether assigning to `symbol` writes the value behind a mutable borrow.
    fn writes_behind(&self, symbol: SymbolId) -> bool {
        self.symbol_type(symbol)
            .and_then(|type_id| self.borrowed(type_id))
            .is_some_and(|(_, mutable)| mutable)
    }

    /// Whether `symbol` borrows from an owner that outlives it. The loans of a
    /// mutex guard end with the guard.
    fn symbol_is_borrowed(&self, symbol: SymbolId) -> bool {
        !self.is_mutex_guard(symbol)
            && self
                .symbol_type(symbol)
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
    fn reach(&self, type_id: CheckedTypeId, kind: Kind) -> Rc<Reach> {
        if let Some(known) = self.reached.borrow().get(&(kind, type_id)) {
            return known.clone();
        }
        let mut reach = Reach::default();
        self.collect_reach(type_id, kind, &mut BTreeSet::new(), &mut reach);
        let reach = Rc::new(reach);
        self.reached
            .borrow_mut()
            .insert((kind, type_id), reach.clone());
        reach
    }

    fn collect_reach(
        &self,
        type_id: CheckedTypeId,
        kind: Kind,
        visited: &mut BTreeSet<CheckedTypeId>,
        reach: &mut Reach,
    ) {
        if !visited.insert(type_id) {
            return;
        }
        if kind != Kind::Pointees {
            reach.types.insert(type_id);
        }
        match self.typed.type_table().get(type_id) {
            Some(CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            }) => reach.opaque |= kind != Kind::Pointees,
            Some(CheckedType::Borrowed { inner, .. }) if kind == Kind::Pointees => {
                reach.types.insert(*inner);
                reach
                    .types
                    .extend(apparent_type_id(self.typed, *inner).ok());
            }
            Some(CheckedType::Borrowed { .. }) if kind == Kind::Stored => return,
            Some(CheckedType::Borrowed { mutable: false, .. }) if kind == Kind::Exclusive => return,
            Some(CheckedType::Routine(_)) | Some(CheckedType::Eventual { .. }) => {
                reach.opaque = true;
            }
            _ => {}
        }
        for inner in self.parts(type_id) {
            self.collect_reach(inner, kind, visited, reach);
        }
    }

    /// The types that a value of a type is directly made of or leads to.
    fn parts(&self, type_id: CheckedTypeId) -> Vec<CheckedTypeId> {
        let mut nested: Vec<CheckedTypeId> = Vec::new();
        nested.extend(self.typed.apparent_type_override(type_id));
        match self.typed.type_table().get(type_id) {
            Some(CheckedType::Declared {
                kind: crate::DeclaredTypeKind::GenericParameter,
                ..
            }) => {}
            Some(CheckedType::Declared { symbol, args, .. }) => {
                nested.extend(args);
                if nested.len() == args.len() {
                    nested.extend(self.symbol_type(*symbol));
                }
            }
            Some(CheckedType::Borrowed { inner, .. }) => nested.push(*inner),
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
            Some(CheckedType::Routine(_))
            | Some(CheckedType::Eventual { .. })
            | Some(CheckedType::ForeignHandle { .. })
            | Some(CheckedType::Builtin(_))
            | None => {}
        }
        nested
    }

    /// Whether a value of a type carries a mutable borrow or a sender, not
    /// counting what lies behind a read-only borrow.
    fn carries(&self, type_id: CheckedTypeId) -> (bool, bool) {
        if let Some(known) = self.carried.borrow().get(&type_id) {
            return *known;
        }
        let (mut mutable, mut sender) = (false, false);
        let (mut open, mut visited) = (vec![type_id], BTreeSet::new());
        while let Some(part) = open.pop() {
            if !visited.insert(part) {
                continue;
            }
            match self.typed.type_table().get(part) {
                Some(CheckedType::Borrowed { mutable: false, .. }) => continue,
                Some(CheckedType::Borrowed { .. }) => mutable = true,
                Some(CheckedType::Channel { .. } | CheckedType::ChannelSender { .. }) => {
                    sender = true;
                }
                _ => {}
            }
            open.extend(self.parts(part));
        }
        self.carried.borrow_mut().insert(type_id, (mutable, sender));
        (mutable, sender)
    }

    /// Whether an operand is a number, truth or character, or lends one.
    fn reads_number(&self, operand: &AstNode) -> bool {
        self.type_of(operand).is_some_and(|type_id| {
            let value = self.borrowed(type_id).map_or(type_id, |(inner, _)| inner);
            matches!(
                self.apparent(value),
                Some(CheckedType::Builtin(
                    BuiltinType::Int(_)
                        | BuiltinType::Float(_)
                        | BuiltinType::Bool
                        | BuiltinType::Char(_)
                ))
            )
        })
    }

    /// Whether a value of a type has a component of a generic type.
    fn is_generic(&self, type_id: CheckedTypeId) -> bool {
        self.reach(type_id, Kind::Components)
            .types
            .iter()
            .any(|part| {
                matches!(
                    self.typed.type_table().get(*part),
                    Some(CheckedType::Declared {
                        kind: crate::DeclaredTypeKind::GenericParameter,
                        ..
                    })
                )
            })
    }

    /// The part of a place that is a read-only borrow, when one leads to it.
    fn read_only<'n>(&self, place: &'n AstNode) -> Option<&'n AstNode> {
        let Some(outer) = outer_place(place) else {
            return self
                .local_symbol(place)
                .is_some_and(|symbol| self.observed.contains(&symbol))
                .then_some(place);
        };
        let lent = self
            .type_of(outer)
            .and_then(|type_id| self.borrowed(type_id));
        match lent {
            Some((_, false)) => Some(outer),
            _ => self.read_only(outer),
        }
    }

    /// Whether borrows lead to the value of a place, and if so, whether all of
    /// them are mutable.
    fn crossed(&self, place: &AstNode) -> Option<bool> {
        let outer = outer_place(place).and_then(|outer| self.crossed(outer));
        let own = self
            .type_of(place)
            .and_then(|type_id| self.borrowed(type_id))
            .map(|(_, mutable)| mutable);
        match (outer, own) {
            (Some(outer), Some(own)) => Some(outer && own),
            (outer, own) => outer.or(own),
        }
    }

    /// Whether a mutable borrow leads to a place or is its value.
    fn behind_borrow(&self, place: &AstNode) -> bool {
        self.type_of(place)
            .is_some_and(|type_id| self.borrowed(type_id).is_some())
            || outer_place(place).is_some_and(|outer| self.behind_borrow(outer))
    }

    /// How a value of `sink` holds `loan`, when it has room for it.
    fn held_as(&self, sink: CheckedTypeId, loan: &Loan) -> Option<Span> {
        let pointees = self.reach(sink, Kind::Pointees);
        if pointees.opaque {
            return Some(loan.span);
        }
        if pointees.types.is_empty() {
            return None;
        }
        self.led_to(&pointees.types, loan)
    }

    /// How a borrow of one of `pointees` holds `loan`, when it can come from it.
    fn led_to(&self, pointees: &BTreeSet<CheckedTypeId>, loan: &Loan) -> Option<Span> {
        let Some(lent) = loan.lent_type else {
            return Some(loan.span);
        };
        let lent = self.borrowed(lent).map_or(lent, |(inner, _)| inner);
        let leads = |kind| {
            let components = self.reach(lent, kind);
            components.opaque
                || pointees
                    .iter()
                    .any(|pointee| components.types.contains(pointee))
        };
        // What a value borrows itself has loans of its own. The value only
        // rests while something behind its mutable borrows is lent on.
        match loan.span {
            Span::Owner if leads(Kind::Stored) => Some(Span::Owner),
            Span::Owner if leads(Kind::Exclusive) => {
                let owned = loan
                    .owner
                    .is_some_and(|owner| !self.symbol_is_borrowed(owner));
                Some(if owned { Span::Copied } else { Span::Owner })
            }
            Span::Owner => None,
            Span::Copied => leads(Kind::Exclusive).then_some(Span::Copied),
            Span::Sender | Span::Beyond => leads(Kind::Components).then_some(loan.span),
        }
    }

    fn keep(&self, mut loans: Loans, sink: Option<CheckedTypeId>) -> Loans {
        if let Some(sink) = sink {
            retain_led(&mut loans, |loan| self.held_as(sink, loan));
            if !self.carries(sink).0 && !self.reach(sink, Kind::Components).opaque {
                loans.iter_mut().for_each(|loan| loan.mutable = false);
            }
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

    fn captured_local(&self, capture: &RoutineCapture) -> Option<SymbolId> {
        self.resolved
            .captured_symbol(capture)
            .filter(|symbol| self.frame_of(*symbol).is_some())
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
        if let Some(frame) = self.frames.last_mut() {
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
                .any(|capture| self.resolved.captured_symbol(capture) == Some(holder))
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
                let writes_holder = names_holder(target) && !self.writes_behind(holder)
                    || matches!(strip_comments(target), AstNode::FieldAccess { object, field: written }
                        if names_holder(object)
                            && (!self.symbol_is_borrowed(holder) || field == Some(written.as_str())));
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
            let reach = self.reach(*field, Kind::Pointees);
            reach.opaque || !reach.types.is_empty()
        })
    }

    /// Notes the use of the loan in `node`, which belongs to `statement`.
    fn note_use<'n>(&self, node: &AstNode, statement: &'n AstNode, search: &mut Search<'n, '_>) {
        if search.used.is_none() && self.uses(node, search.holder, search.field) {
            search.used = Some(statement);
        }
    }

    fn body_ways<'n>(&self, body: &'n [AstNode], search: &mut Search<'n, '_>) -> Ways {
        let mut ways = Ways::ON;
        for statement in body.iter().map(strip_comments) {
            ways = ways.then(self.statement_ways(statement, search));
            if !ways.on || search.is_over() {
                break;
            }
        }
        ways
    }

    fn statement_ways<'n>(&self, statement: &'n AstNode, search: &mut Search<'n, '_>) -> Ways {
        match statement {
            AstNode::Block { statements, .. } => self.body_ways(statements, search),
            AstNode::When {
                expr,
                cases,
                default,
            } => {
                self.note_use(expr, statement, search);
                self.arms_ways(cases, default.as_deref(), false, search)
            }
            AstNode::Select { arms, default, .. } => {
                for arm in arms {
                    self.note_use(&arm.channel, statement, search);
                }
                let mut ways = match default {
                    Some(body) => self.body_ways(body, search),
                    None => Ways::ON,
                };
                for arm in arms {
                    ways = ways.or(self.body_ways(&arm.body, search));
                }
                ways
            }
            AstNode::Loop {
                condition, body, ..
            } => {
                if let LoopCondition::Iteration { iterable, .. } = condition.as_ref() {
                    self.note_use(iterable, statement, search);
                }
                if let Some(test) = loop_test(condition) {
                    self.note_use(test, statement, search);
                }
                self.round_ways(condition, body, search)
            }
            AstNode::Break => Ways {
                breaks: true,
                ..Ways::default()
            },
            AstNode::Assignment { target, .. } => {
                self.note_use(statement, statement, search);
                let whole = self.local_symbol(target) == Some(search.holder)
                    && !self.writes_behind(search.holder);
                let part = search.field.is_some()
                    && direct_field(target) == search.field
                    && self.root_symbol(target) == Some(search.holder);
                let ways = self.simple_ways(statement);
                Ways {
                    on: ways.on && !whole && !part,
                    ..ways
                }
            }
            _ => {
                self.note_use(statement, statement, search);
                self.simple_ways(statement)
            }
        }
    }

    /// The ways out of a statement without bodies of its own.
    fn simple_ways(&self, statement: &AstNode) -> Ways {
        Ways {
            on: !crate::leaving::always_leaves(self.typed, statement),
            breaks: statement.breaks_loop(),
            returns: leaves_early(statement),
        }
    }

    fn arms_ways<'n>(
        &self,
        cases: &'n [WhenCase],
        default: Option<&'n [AstNode]>,
        tested: bool,
        search: &mut Search<'n, '_>,
    ) -> Ways {
        let mut ways = match default {
            Some(body) => self.body_ways(body, search),
            None if crate::leaving::arms_always_leave(self.typed, cases, None) => Ways::default(),
            None => Ways::ON,
        };
        for (index, case) in cases.iter().enumerate() {
            let (condition, body) = case_parts(case);
            if let Some(condition) = condition.filter(|_| index > 0 || !tested) {
                self.note_use(condition, condition, search);
            }
            ways = ways.or(self.body_ways(body, search));
        }
        ways
    }

    /// The ways from the start of a round to the code around the loop.
    fn round_ways<'n>(
        &self,
        condition: &LoopCondition,
        body: &'n [AstNode],
        search: &mut Search<'n, '_>,
    ) -> Ways {
        let round = self.body_ways(body, search);
        Ways {
            on: round.breaks || !condition.is_always_true(),
            breaks: false,
            returns: round.returns,
        }
    }

    fn finalized(&self, holder: SymbolId) -> bool {
        self.symbol_type(holder)
            .is_some_and(|type_id| type_contains_fin(self.typed, type_id))
    }

    /// The use that can still reach the loan `holder` keeps in `field`.
    fn live_use<'n>(
        &'n self,
        holder: SymbolId,
        field: Option<&str>,
        live: &'n Live<'_>,
    ) -> Option<Use<'n>> {
        if let Some(node) = self.next_use(holder, field, live) {
            return Some(Use::Node(node));
        }
        let deferred = self
            .frames
            .iter()
            .flat_map(|frame| &frame.deferred)
            .find(|block| self.uses(block, holder, field));
        if let Some(block) = deferred {
            return Some(Use::Deferred(block));
        }
        if self.finalized(holder) {
            return Some(Use::Finalizer);
        }
        self.symbol_type(holder)
            .is_some_and(|type_id| type_is_eventual(self.typed, type_id))
            .then_some(Use::Pending)
    }

    /// Whether the caller of the routine gets `holder` back with `loan` in it.
    fn caller_sees(&self, holder: SymbolId, loan: &Loan, live: &Live<'_>) -> bool {
        let shared = self.frame_of(holder) == Some(0)
            && !loan.names(holder)
            && (self.outlives_routine(holder)
                || self
                    .symbol_type(holder)
                    .is_some_and(|type_id| self.carries(type_id) != (false, false)));
        shared && self.ways_ahead(live, &mut Search::new(holder, loan.field.as_deref(), true))
    }

    /// The first statement after `live` that reaches a held loan.
    fn next_use<'n>(
        &self,
        holder: SymbolId,
        field: Option<&str>,
        live: &'n Live<'_>,
    ) -> Option<&'n AstNode> {
        let mut search = Search::new(holder, field, false);
        self.ways_ahead(live, &mut search);
        search.used
    }

    /// Whether a way through the code ahead leaves the routine with the loan.
    fn ways_ahead<'n>(&self, live: &'n Live<'_>, search: &mut Search<'n, '_>) -> bool {
        let mut ways = Ways::ON;
        let mut point = Some(live);
        while let Some(current) = point {
            ways = match &current.rest {
                Rest::Loop {
                    condition,
                    body,
                    depth,
                } => {
                    let outer = self
                        .frame_of(search.holder)
                        .is_none_or(|frame| frame < *depth);
                    let mut next = Ways::ON;
                    if ways.on && outer {
                        if let Some(test) = loop_test(condition) {
                            self.note_use(test, test, search);
                        }
                        next = self.round_ways(condition, body, search);
                    }
                    Ways {
                        on: ways.breaks || ways.on && next.on,
                        breaks: false,
                        returns: ways.returns || ways.on && next.returns,
                    }
                }
                _ if !ways.on => ways,
                Rest::Nodes(nodes) => {
                    for node in nodes {
                        self.note_use(node, node, search);
                    }
                    ways
                }
                Rest::Body(body) => ways.then(self.body_ways(body, search)),
                Rest::Arms {
                    cases,
                    default,
                    tested,
                } => ways.then(self.arms_ways(cases, *default, *tested, search)),
                Rest::Round { condition, body } => {
                    let mut round = self.body_ways(body, search);
                    round.breaks |= !condition.is_always_true();
                    ways.then(round)
                }
                Rest::Break => ways.then(Ways {
                    breaks: true,
                    ..Ways::default()
                }),
            };
            if search.is_over() || !ways.on && !ways.breaks {
                break;
            }
            point = current.next;
        }
        ways.on || ways.breaks || ways.returns
    }

    /// The innermost expression of `node` that uses a held loan.
    fn use_site(
        &self,
        node: &AstNode,
        holder: SymbolId,
        field: Option<&str>,
    ) -> Option<SyntaxOrigin> {
        let mut site = None;
        node.for_each_child(&mut |child| {
            if site.is_none() && self.uses(child, holder, field) {
                site = self.use_site(child, holder, field);
            }
        });
        site.or_else(|| node_origin(self.resolved, node))
    }

    /// Say who holds `loan`, why it still matters, and what to do about it.
    fn explain(&self, holder: SymbolId, loan: &Loan, later: Option<&Use<'_>>) -> String {
        let name = self.name(holder);
        if loan.owner == Some(holder) {
            return format!("; one part of '{name}' holds a borrow of another part");
        }
        let held = match (loan.span, loan.mutable) {
            (Span::Copied, true) => "a copy of the mutable borrow in it",
            (Span::Copied, false) => "a borrow taken through it",
            (_, true) => "a mutable borrow of it",
            (_, false) => "a borrow of it",
        };
        let (reason, advice) = match later {
            Some(Use::Deferred(_)) => (
                "a deferred block still uses it",
                format!("let '{name}' hold a copy instead"),
            ),
            Some(Use::Finalizer) => (
                "its finalizer still runs",
                format!("let '{name}' hold a copy instead"),
            ),
            Some(Use::Pending) => ("its task is still pending", format!("await '{name}' first")),
            Some(Use::Caller) => (
                "the caller of the routine gets it back",
                format!("let '{name}' hold a copy instead"),
            ),
            _ => (
                "is used later",
                format!("finish with '{name}' first, or let it hold a copy"),
            ),
        };
        format!("; '{name}' holds {held} and {reason}; {advice}")
    }

    /// Point at the later use that an error is about.
    fn with_use(
        &self,
        error: TypecheckError,
        holder: SymbolId,
        loan: &Loan,
        later: Option<&Use<'_>>,
    ) -> TypecheckError {
        let site = match later {
            Some(Use::Node(node) | Use::Deferred(node)) => {
                self.use_site(node, holder, loan.field.as_deref())
            }
            _ => None,
        };
        match site {
            Some(site) => {
                let label = format!("'{}' is still used here", self.name(holder));
                error.with_related_origin(site, label)
            }
            None => error,
        }
    }

    fn is_mutex_guard(&self, symbol: SymbolId) -> bool {
        self.typed
            .typed_symbol(symbol)
            .is_some_and(|symbol| symbol.is_mutex_guard)
    }

    /// Refuse to end a mutex guard while a borrow taken through it is used later.
    fn check_guard_end(
        &self,
        guard: SymbolId,
        node: &AstNode,
        state: &State,
        live: &Live<'_>,
    ) -> Checked<()> {
        if !self.is_mutex_guard(guard) {
            return Ok(());
        }
        let used = state.held.iter().find_map(|(holder, loans)| {
            loans
                .iter()
                .find(|loan| {
                    let field = loan.field.as_deref();
                    loan.owner == Some(guard) && self.live_use(*holder, field, live).is_some()
                })
                .map(|loan| (*holder, loan))
        });
        let Some((holder, loan)) = used else {
            return Ok(());
        };
        let message = format!(
            "mutex guard '{}' cannot end here, because '{}' still borrows the locked value and is used later; finish with '{}' first, or copy the fields it needs",
            self.name(guard),
            self.name(holder),
            self.name(holder)
        );
        Err(self.error(
            TypecheckErrorKind::Ownership,
            message,
            node,
            loan,
            "borrow created here",
        ))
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
                && matches!(loan.span, Span::Owner | Span::Copied)
                && (access.exclusive() || loan.mutable)
                && loan.overlaps(place)
        };
        // Moving or lending all of an owner takes a borrow of itself along.
        let whole = access.exclusive() && !matches!(access, Access::Write | Access::Replace);
        let held = || {
            state.held.iter().find_map(|(holder, loans)| {
                let own = *holder == owner;
                if own && matches!(access, Access::Replace) {
                    return None;
                }
                let lends = |loan: &&Loan| blocks(loan) && !loan.names(*holder);
                loans.iter().filter(lends).find_map(|loan| {
                    let later = self
                        .live_use(*holder, loan.field.as_deref(), live)
                        .or_else(|| {
                            let seen = self.caller_sees(*holder, loan, live);
                            seen.then_some(Use::Caller)
                        });
                    (later.is_some() || own && whole && !borrowed).then_some((loan, *holder, later))
                })
            })
        };
        let in_flight = self
            .temporaries
            .iter()
            .flatten()
            .find(|loan| blocks(loan) && (loan.span != Span::Copied || access.exclusive()));
        let mut tasks = self.frames.iter().flat_map(|frame| &frame.tasks).flatten();
        let (loan, holder, detail) = if let Some(loan) = in_flight {
            let detail = if self.leaving {
                "; the value that leaves the routine still holds a borrow of it"
            } else {
                "; another part of this statement still holds a borrow of it"
            };
            (loan, None, detail.to_string())
        } else if let Some(loan) = tasks.find(|loan| blocks(loan)) {
            let detail = "; a spawned task holds a borrow of it until this scope ends";
            (loan, None, detail.to_string())
        } else if let Some((loan, holder, later)) = held() {
            let detail = self.explain(holder, loan, later.as_ref());
            (loan, Some((holder, later)), detail)
        } else {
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
        let error = self.error(kind, message + &detail, node, loan, label);
        Err(match holder {
            Some((holder, later)) => self.with_use(error, holder, loan, later.as_ref()),
            None => error,
        })
    }

    /// Refuse a change of a place that a read-only borrow leads to.
    fn check_writable(&self, place: &AstNode, lent: bool, node: &AstNode) -> Checked<()> {
        let own = || {
            let type_id = self.type_of(place).filter(|_| lent)?;
            let (_, mutable) = self.borrowed(type_id)?;
            (!mutable).then_some(place)
        };
        let Some(lender) = self.read_only(place).or_else(own) else {
            return Ok(());
        };
        let message = format!(
            "cannot change '{}' through the read-only borrow '{}'; hold a '[mut, bor]' borrow there, or change the owner itself",
            place_text(place),
            place_text(lender)
        );
        Err(match self.origin(node) {
            Some(origin) => {
                TypecheckError::with_origin(TypecheckErrorKind::BorrowMutability, message, origin)
            }
            None => TypecheckError::new(TypecheckErrorKind::BorrowMutability, message),
        })
    }

    /// Follow a mutable borrow that a transfer copies out of a place. The place
    /// keeps its borrow too, so it rests while the copy is in use.
    fn copy_out(
        &self,
        node: &AstNode,
        slot: Option<CheckedTypeId>,
        loans: &mut Loans,
        state: &State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let type_id = self.type_of(node);
        if !slot
            .or(type_id)
            .is_some_and(|type_id| self.carries(type_id).0)
        {
            return Ok(());
        }
        let lent = type_id.and_then(|type_id| self.borrowed(type_id));
        let lender = match lent {
            Some((_, false)) => Some(node),
            _ => self.read_only(node),
        };
        if let Some(lender) = lender {
            let lender = place_text(lender);
            let taken = match lent {
                Some((_, false)) => "take a mutable borrow".to_string(),
                _ => format!("copy the mutable borrow in '{}'", place_text(node)),
            };
            let message = format!(
                "cannot {taken} out of the read-only borrow '{lender}'; use it in place, or lend the owner with '[mut, bor]'"
            );
            return Err(match self.origin(node) {
                Some(origin) => TypecheckError::with_origin(
                    TypecheckErrorKind::BorrowMutability,
                    message,
                    origin,
                ),
                None => TypecheckError::new(TypecheckErrorKind::BorrowMutability, message),
            });
        }
        let Some(root) = self.root_symbol(node) else {
            return Ok(());
        };
        let carried = loans
            .iter()
            .any(|loan| loan.mutable && loan.span != Span::Copied);
        if !carried {
            return Ok(());
        }
        let copy = Loan {
            span: Span::Copied,
            ..self.loan(root, place_fields(node), true, self.origin(node))
        };
        let twice = self.temporaries.iter().flatten().find(|loan| {
            loan.span == Span::Copied && loan.owner == Some(root) && loan.overlaps(&copy.place)
        });
        if let Some(earlier) = twice {
            let message = format!(
                "borrow conflicts with an active borrow of the same owner; this statement takes the mutable borrow in '{}' twice",
                place_text(node)
            );
            return Err(self.error(
                TypecheckErrorKind::BorrowConflict,
                message,
                node,
                earlier,
                "taken here first",
            ));
        }
        let access = Access::Borrow { mutable: true };
        self.access(state, live, (root, &copy.place), access, node)?;
        loans.push(copy);
        Ok(())
    }

    /// A value that is copied out of a borrowed parameter keeps no part of the
    /// storage the parameter lends, only the borrows that came with it.
    fn detach(&self, node: &AstNode, loans: &mut Loans) {
        let root = self
            .root_symbol(node)
            .filter(|root| self.symbol_is_borrowed(*root));
        for loan in loans {
            if root.is_some() && loan.owner == root && loan.span == Span::Owner {
                loan.span = Span::Beyond;
                loan.place.clear();
            }
        }
    }

    fn is_mutex(&self, symbol: SymbolId) -> bool {
        self.typed
            .typed_symbol(symbol)
            .is_some_and(|symbol| symbol.is_mutex)
    }

    /// Whether storage behind `symbol` belongs to the caller.
    fn outlives_routine(&self, symbol: SymbolId) -> bool {
        self.frame_of(symbol) == Some(0)
            && (self.is_mutex(symbol)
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
        let (owner, name) = (self.name(owner), self.name(holder));
        let advice = if self.frame_of(holder) == Some(0) {
            format!("store a copy, or let the caller of the routine own '{owner}'")
        } else {
            format!("store a copy, or declare '{owner}' before '{name}'")
        };
        format!(
            "cannot store a borrow of the owned local '{owner}' in '{name}'; the borrow would dangle after '{owner}' goes out of scope; {advice}"
        )
    }

    /// Refuse stored loans of temporaries, and loans of locals that are stored
    /// `outside` of the routine.
    fn check_stored(
        &self,
        holder: SymbolId,
        loans: &Loans,
        outside: bool,
        node: &AstNode,
    ) -> Checked<()> {
        for loan in loans {
            let message = match loan.owner {
                None => format!(
                    "cannot store a borrow of a temporary value in '{}'; the borrow would dangle after the statement ends; bind the value to a name first",
                    self.name(holder)
                ),
                Some(owner)
                    if outside && loan.span == Span::Owner && !self.symbol_is_borrowed(owner) =>
                {
                    self.dangling_store(owner, holder)
                }
                Some(_) => continue,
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
            .filter(|(_, field)| self.held_as(**field, loan).is_some());
        match (roomy.next(), roomy.next()) {
            (Some((name, _)), None) => Some(name.clone()),
            _ => None,
        }
    }

    /// Record that `holder` now holds `loans`.
    fn store(
        &self,
        state: &mut State,
        holder: SymbolId,
        loans: Loans,
        (overwrite, reached): (Overwrite<'_>, Reached<'_>),
        node: &AstNode,
    ) -> Checked<()> {
        self.store_along(
            state,
            holder,
            loans,
            (overwrite, reached),
            node,
            &mut vec![],
        )
    }

    /// Store in `holder` and in the owners it leads to that are not part of
    /// `trail` yet.
    fn store_along(
        &self,
        state: &mut State,
        holder: SymbolId,
        loans: Loans,
        (overwrite, reached): (Overwrite<'_>, Reached<'_>),
        node: &AstNode,
        trail: &mut Vec<SymbolId>,
    ) -> Checked<()> {
        if trail.contains(&holder) {
            return Ok(());
        }
        trail.push(holder);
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
        self.check_stored(holder, &loans, self.outlives_routine(holder), node)?;
        if let Reached::Behind(field) = reached {
            let sinks = state.held.get(&holder).cloned().unwrap_or_default();
            let given = untagged(loans.clone());
            self.store_behind(state, &sinks, field, &given, node, trail)?;
        }
        // Nothing can be read back through a sender.
        let sends = holder_type.is_some_and(|type_id| {
            matches!(
                self.typed.type_table().get(type_id),
                Some(CheckedType::ChannelSender { .. })
            )
        });
        if sends && matches!(reached, Reached::Behind(_)) {
            return Ok(());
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

    /// Store `given` in the owners that the mutable loans and senders among
    /// `sinks` lead to.
    fn store_behind(
        &self,
        state: &mut State,
        sinks: &Loans,
        field: Option<&str>,
        given: &Loans,
        node: &AstNode,
        trail: &mut Vec<SymbolId>,
    ) -> Checked<()> {
        for sink in sinks {
            let Some(owner) = sink.owner else {
                continue;
            };
            let elsewhere = match (field, &sink.field) {
                (Some(field), Some(held)) => field != held,
                _ => false,
            };
            if elsewhere || !self.is_sink(sink) {
                continue;
            }
            match sink.span {
                Span::Copied => {}
                Span::Beyond => {
                    let kept = self.keep(given.clone(), self.symbol_type(owner));
                    self.record_store(owner, &kept);
                    self.check_stored(owner, &kept, true, node)?;
                    add_loans(state.held.entry(owner).or_default(), kept);
                }
                Span::Owner | Span::Sender => {
                    let mut kept = given.clone();
                    kept.retain(|loan| !loan.rests_in(owner));
                    let into = (Overwrite::Nothing, Reached::Behind(None));
                    self.store_along(state, owner, kept, into, node, trail)?;
                }
            }
        }
        Ok(())
    }

    /// Whether something can be stored in the owner of `loan` through it.
    fn is_sink(&self, loan: &Loan) -> bool {
        loan.mutable
            || loan.span == Span::Sender
            || loan.owner.is_some_and(|owner| self.is_mutex(owner))
    }

    /// Store what a call is given in the places that `sink` lets it write.
    fn hand_over(&self, state: &mut State, sink: &Operand<'_>, mut given: Loans) -> Checked<()> {
        let through = sink.slot.and_then(|slot| self.borrowed(slot));
        let channel = sink.slot.is_some_and(|slot| {
            matches!(
                self.typed.type_table().get(slot),
                Some(CheckedType::Channel { .. } | CheckedType::ChannelSender { .. })
            )
        });
        if through.is_some_and(|(_, mutable)| !mutable) || given.is_empty() {
            return Ok(());
        }
        let direct = sink
            .root
            .filter(|root| through.is_some() || channel || self.is_mutex(*root));
        if let Some(root) = direct {
            given.retain(|loan| {
                !loan.rests_in(root)
                    && through.is_none_or(|(inner, _)| self.held_as(inner, loan).is_some())
            });
            if given.is_empty() {
                return Ok(());
            }
            let into = Reached::Behind(first_field(sink.node));
            return self.store(state, root, given, (Overwrite::Nothing, into), sink.node);
        }
        if sink
            .slot
            .is_some_and(|slot| self.carries(slot) == (false, false))
        {
            return Ok(());
        }
        self.store_behind(state, &sink.loans, None, &given, sink.node, &mut vec![])
    }

    /// The parameters whose types the caller of a generic routine chooses.
    fn open_parameters(&self) -> Vec<String> {
        let parameters = self.frames.first().map(|frame| frame.symbols.as_slice());
        parameters
            .unwrap_or_default()
            .iter()
            .filter(|symbol| {
                self.symbol_type(**symbol)
                    .is_some_and(|type_id| self.is_generic(type_id))
            })
            .map(|symbol| self.name(*symbol).to_string())
            .collect()
    }

    /// Remember what a generic routine hands to a value of an open type, which
    /// may keep it behind a mutable borrow that only the caller knows of.
    fn hand_to_open(&self, given: &Loans, lends: bool) {
        let Some(routine) = self.current else {
            return;
        };
        let local = |loan: &Loan| {
            loan.owner
                .is_none_or(|owner| loan.span == Span::Owner && !self.symbol_is_borrowed(owner))
        };
        let lends = lends || given.iter().any(local);
        let mut stores = self.found.borrow_mut();
        for open in self.open_parameters() {
            for owner in given.iter().filter_map(|loan| loan.owner) {
                if self.frame_of(owner) == Some(0) && self.name(owner) != open {
                    let from = self.name(owner).to_string();
                    stores.kept.insert((routine, open.clone(), from));
                }
            }
            if lends {
                stores.lent.insert((routine, open));
            }
        }
    }

    /// Refuse a value that holds a mutable borrow where a generic routine lends
    /// its own values to it.
    fn check_open(&self, callee: Option<SymbolId>, sink: &Operand<'_>) -> Checked<()> {
        let (Some(callee), Some(param), Some(slot)) = (callee, &sink.param, sink.slot) else {
            return Ok(());
        };
        let known = self.known.contains_key(&callee);
        let lent = self.told.lent.contains(&(callee, param.clone()));
        let constrained = || {
            self.typed
                .typed_symbol(callee)
                .is_some_and(|symbol| !symbol.generic_constraints.is_empty())
        };
        if !lent && (known || !constrained()) {
            return Ok(());
        }
        if self.is_generic(slot) {
            self.hand_to_open(&Loans::new(), true);
        }
        if self.carries(slot) == (false, false) || self.holds_no_borrow(slot) {
            return Ok(());
        }
        let Some(loan) = sink.loans.iter().find(|loan| self.is_sink(loan)) else {
            return Ok(());
        };
        let message = format!(
            "cannot pass '{}' as '{param}' of '{}': the generic routine lends values of its own to it, and they could be kept behind the mutable borrow it holds",
            place_text(sink.node),
            self.name(callee)
        );
        Err(self.error(
            TypecheckErrorKind::Ownership,
            message,
            sink.node,
            loan,
            "mutable borrow created here",
        ))
    }

    /// Remember which parameters end up holding loans of other ones.
    fn record_store(&self, holder: SymbolId, loans: &Loans) {
        let Some(routine) = self.current.filter(|_| self.frame_of(holder) == Some(0)) else {
            return;
        };
        let stored = loans.iter().filter(|loan| !loan.names(holder));
        for owner in stored.filter_map(|loan| loan.owner) {
            if self.frame_of(owner) == Some(0) {
                let pair = (self.name(holder).to_string(), self.name(owner).to_string());
                self.found
                    .borrow_mut()
                    .kept
                    .insert((routine, pair.0, pair.1));
            }
        }
    }

    /// Whether a value of a type has no room for a borrow.
    fn holds_no_borrow(&self, type_id: CheckedTypeId) -> bool {
        let inner = self.borrowed(type_id).map_or(type_id, |(inner, _)| inner);
        let reach = self.reach(inner, Kind::Pointees);
        !reach.opaque && reach.types.is_empty()
    }

    /// Record that a routine may have stored a borrow of one part of an argument
    /// in another part of it.
    fn tie_knot(&self, callee: Option<SymbolId>, sink: &Operand<'_>, state: &mut State) {
        let Some((inner, true)) = sink.slot.and_then(|slot| self.borrowed(slot)) else {
            return;
        };
        let apart = callee
            .zip(sink.param.as_ref())
            .is_some_and(|(callee, param)| {
                self.known.contains_key(&callee)
                    && !self
                        .told
                        .kept
                        .contains(&(callee, param.clone(), param.clone()))
            });
        let within = self.reach(inner, Kind::Pointees);
        let stored = self.reach(inner, Kind::Stored);
        if apart || within.types.is_disjoint(&stored.types) {
            return;
        }
        for loan in &sink.loans {
            let Some(owner) = loan
                .owner
                .filter(|_| loan.mutable && loan.span == Span::Owner)
            else {
                continue;
            };
            let knot = Loan {
                mutable: false,
                lent_type: Some(inner),
                field: None,
                origin: loan.origin.clone().or_else(|| self.origin(sink.node)),
                ..loan.clone()
            };
            let knots = vec![knot];
            self.record_store(owner, &knots);
            add_loans(state.held.entry(owner).or_default(), knots);
        }
    }

    /// Whether a routine is known not to keep one argument in another.
    fn leaves_apart(
        &self,
        callee: Option<SymbolId>,
        sink: &Operand<'_>,
        given: &Operand<'_>,
    ) -> bool {
        let receiver = "self".to_string();
        let into = sink.param.as_ref();
        let into = into.or_else(|| sink.receives.then_some(&receiver));
        let (Some(callee), Some(into), Some(from)) = (callee, into, &given.param) else {
            return false;
        };
        let is_known = self
            .known
            .get(&callee)
            .is_some_and(|params| params.contains(into) && params.contains(from));
        // What a value behind a borrow holds is not told apart from its storage.
        let is_told = given.slot.is_some_and(|slot| {
            let plain = |loan: &Loan| {
                loan.lent_type
                    .is_some_and(|lent| self.holds_no_borrow(lent))
            };
            self.borrowed(slot).is_none()
                || self.holds_no_borrow(slot) && given.loans.iter().all(plain)
        });
        is_known
            && is_told
            && !self
                .told
                .kept
                .contains(&(callee, into.clone(), from.clone()))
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
            let dangling = |loan: &&Loan| loan.span == Span::Owner && gone(loan);
            for loan in loans.iter().filter(dangling) {
                let Some(owner) = loan.owner.filter(|owner| !self.symbol_is_borrowed(*owner))
                else {
                    continue;
                };
                if let Some(later) = self.live_use(*holder, loan.field.as_deref(), live) {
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
                    return Err(self.with_use(error, *holder, loan, Some(&later)));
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
            } else if let Some(type_id) = self
                .symbol_type(symbol.id)
                .filter(|type_id| !self.holds_no_borrow(*type_id))
            {
                let carries = self.carries(type_id) != (false, false);
                let loan = Loan {
                    span: Span::Beyond,
                    ..self.loan(symbol.id, Vec::new(), carries, None)
                };
                state.held.insert(symbol.id, vec![loan]);
            }
        }
        if let AstNode::AnonymousFun { captures, .. } | AstNode::AnonymousPro { captures, .. } =
            node
        {
            let observes = |name: &str| {
                captures.iter().any(|capture| {
                    capture.operation == Some(OwnershipOption::Borrow)
                        && !capture.mutable
                        && canonical_identifier_key(&capture.name) == canonical_identifier_key(name)
                })
            };
            let symbols = self.resolved.symbols_in_scope(scope).into_iter();
            self.observed.extend(
                symbols
                    .filter(|symbol| symbol.kind == SymbolKind::Capture && observes(&symbol.name))
                    .map(|symbol| symbol.id),
            );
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
            span: Span::Owner,
            owner: Some(owner),
            lent_type: self.symbol_type(owner),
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

    /// Run the deferred blocks of the frames from `depth` on, innermost first,
    /// while a value that holds `leaving` is on its way out.
    fn run_deferred(
        &mut self,
        depth: usize,
        leaving: Loans,
        reported: bool,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let registered: Vec<_> = self.frames[depth..]
            .iter()
            .map(|frame| frame.deferred.clone())
            .collect();
        self.temporaries.push(leaving);
        for index in (depth..self.frames.len()).rev() {
            while let Some(block) = self.frames[index].deferred.pop() {
                let body = match block {
                    AstNode::Dfr { body, .. } => body,
                    AstNode::Edf { body, .. } if reported => body,
                    _ => continue,
                };
                let before = state.clone();
                self.block(body, Vec::new(), None, Want::Nothing, state, live)?;
                if state.dead {
                    *state = before;
                }
            }
        }
        self.temporaries.pop();
        for (frame, deferred) in self.frames[depth..].iter_mut().zip(registered) {
            frame.deferred = deferred;
        }
        Ok(())
    }

    /// Leave the routine with a value that holds `loans`.
    fn leave(&mut self, loans: Loans, reported: bool, state: &mut State) -> Checked<()> {
        let mut last = state.clone();
        let mut lent = loans;
        lent.retain(|loan| loan.span == Span::Owner);
        for loan in &mut lent {
            loan.mutable = false;
        }
        let outer = std::mem::replace(&mut self.leaving, true);
        self.run_deferred(0, lent, reported, &mut last, &Live::end())?;
        self.leaving = outer;
        state.dead = true;
        Ok(())
    }

    /// Run deferred blocks, then refuse loans the closing scope leaves behind.
    fn close_scope(
        &mut self,
        node: Option<&'a AstNode>,
        result: &Loans,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        if !state.dead {
            self.run_deferred(self.frames.len() - 1, result.clone(), false, state, live)?;
        }
        let Some(frame) = self.frames.last() else {
            return Ok(());
        };
        for loan in result {
            let local = loan.owner.filter(|owner| {
                loan.span == Span::Owner
                    && frame.symbols.contains(owner)
                    && !self.symbol_is_borrowed(*owner)
            });
            if let (Some(owner), Some(node)) = (local, node) {
                let message = format!(
                    "cannot yield a borrow of the owned local '{}'; the borrow would dangle after its scope ends; declare it outside of the scope, or yield a copy",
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
                let later = loan.owner.filter(|owner| {
                    loan.span == Span::Owner && frame.symbols[index + 1..].contains(owner)
                });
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
            .filter(|loan| slot.is_none_or(|slot| self.held_as(slot, loan).is_some()))
        {
            let message = match loan.owner {
                None => format!(
                    "cannot {verb} a borrow of a temporary value; the borrow would dangle after the routine {ends}; {verb} the value itself"
                ),
                Some(_) if matches!(loan.span, Span::Copied | Span::Sender) => continue,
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
                Some(_) if loan.span == Span::Beyond => continue,
                Some(owner) => format!(
                    "cannot {verb} a borrow of the owned local '{name}'; the borrow would dangle after the routine {ends}; {verb} the value itself, or take '{name}' as a '[bor]' parameter",
                    name = self.name(owner)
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
                    && !self.reach(type_id, Kind::Pointees).opaque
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
            AstNode::Identifier { .. } => self.read_binding(node, expected, want, state, live),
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
                let loans = untagged(self.keep(loans, type_id));
                self.read_out(node, loans, expected, want, state, live)
            }
            AstNode::IndexAccess { container, index } => {
                let loans = self.eval(container, None, Want::Read, state, live)?;
                self.eval(index, None, Want::Read, state, live)?;
                let loans = untagged(self.keep(loans, self.type_of(node)));
                self.read_out(node, loans, expected, want, state, live)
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
                let loans = untagged(self.keep(loans, self.type_of(node)));
                self.read_out(node, loans, expected, want, state, live)
            }
            AstNode::ChannelAccess { channel, endpoint } => {
                let mut loans = self.eval(channel, None, Want::Read, state, live)?;
                if let (ChannelEndpoint::Tx, Some(symbol)) = (endpoint, self.root_symbol(channel)) {
                    loans = vec![Loan {
                        span: Span::Sender,
                        ..self.loan(symbol, Vec::new(), false, self.origin(node))
                    }];
                }
                Ok(loans)
            }
            AstNode::OwnershipOp {
                options, operand, ..
            } => self.eval_ownership(node, options, operand, expected, state, live),
            AstNode::UnaryOp { op, operand } => match op {
                UnaryOperator::GiveBack => {
                    if let Some(symbol) = self.local_symbol(operand) {
                        state.held.remove(&symbol);
                        self.check_guard_end(symbol, node, state, live)?;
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
                    let loans = untagged(self.keep(loans, self.type_of(node)));
                    self.read_out(node, loans, expected, want, state, live)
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
                state.dead |= crate::leaving::never_returns(self.typed, node);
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
                self.eval_captures(node, captures, false, state, live)
            }
            AstNode::Spawn { task, detached } => {
                let loans = match strip_comments(task) {
                    routine @ (AstNode::AnonymousFun { captures, .. }
                    | AstNode::AnonymousPro { captures, .. }) => {
                        self.eval_captures(routine, captures, true, state, live)?
                    }
                    task => self.eval(task, None, Want::Nothing, state, live)?,
                };
                let escaping = loans.iter().find(|loan| {
                    loan.span != Span::Sender
                        && loan
                            .owner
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
                    let into = (Overwrite::All, Reached::Holder);
                    self.store(state, symbol, loans, into, node)?;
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
                            let into = (Overwrite::All, Reached::Holder);
                            self.store(state, symbol, loans, into, node)?;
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
                    let loans = self.keep(loans, self.return_type);
                    self.leave(loans, false, state)?;
                } else {
                    self.leave(Loans::new(), false, state)?;
                }
                Ok(Loans::new())
            }
            AstNode::Break => {
                if let Some(depth) = self.breaks.last().map(|(depth, _)| *depth) {
                    let mut path = state.clone();
                    let out = Live {
                        rest: Rest::Break,
                        next: Some(live),
                    };
                    self.run_deferred(depth, Loans::new(), false, &mut path, &out)?;
                    if let Some((_, paths)) = self.breaks.last_mut() {
                        paths.push(path);
                    }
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

    /// Finish reading a value out of a place.
    fn read_out(
        &self,
        node: &AstNode,
        mut loans: Loans,
        slot: Option<CheckedTypeId>,
        want: Want,
        state: &State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        self.detach(node, &mut loans);
        if want == Want::Take {
            self.copy_out(node, slot, &mut loans, state, live)?;
        }
        Ok(loans)
    }

    fn read_binding(
        &mut self,
        node: &AstNode,
        slot: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let Some(symbol) = self.local_symbol(node) else {
            return Ok(Loans::new());
        };
        let taken = node
            .syntax_id()
            .is_some_and(|syntax_id| self.typed.takes_payload(syntax_id));
        self.empty_payload(node, symbol, state, live)?;
        let moves = taken
            || want == Want::Take
                && self
                    .symbol_type(symbol)
                    .is_some_and(|type_id| ownership_moves_on_transfer(self.typed, type_id));
        if moves {
            self.access(state, live, (symbol, &[]), Access::Move, node)?;
            return Ok(state.held.remove(&symbol).unwrap_or_default());
        }
        self.access(state, live, (symbol, &[]), Access::Read, node)?;
        let mut loans = state.held.get(&symbol).cloned().unwrap_or_default();
        if want == Want::Take {
            if slot.is_some_and(|slot| self.expected_borrow(slot).is_none()) {
                self.detach(node, &mut loans);
            }
            self.copy_out(node, slot, &mut loans, state, live)?;
        }
        if self.is_mutex_guard(symbol) {
            loans.push(self.loan(symbol, Vec::new(), false, self.origin(node)));
        }
        Ok(loans)
    }

    /// Check the owners that lose the payload which `node` takes or splits
    /// through `symbol`.
    fn empty_payload(
        &self,
        node: &AstNode,
        symbol: SymbolId,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let name = place_root(node).and_then(AstNode::syntax_id);
        self.empty_holders(name, symbol, node, state, live)
    }

    fn empty_holders(
        &self,
        name: Option<SyntaxNodeId>,
        symbol: SymbolId,
        node: &AstNode,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let takes = name.is_some_and(|name| {
            self.typed.takes_payload(name) || self.typed.splits_payload(name).is_some()
        });
        if !takes {
            return Ok(());
        }
        let mut own = state.held.remove(&symbol).unwrap_or_default();
        let mut viewer = symbol;
        while let Some(PayloadHolder::Place { owner, fields }) =
            self.typed.payload_view(viewer).map(|view| &view.holder)
        {
            let access = if fields.is_empty() {
                Access::Move
            } else {
                Access::Write
            };
            self.access(state, live, (*owner, fields), access, node)?;
            own.retain(|loan| loan.owner != Some(*owner));
            viewer = *owner;
        }
        if !own.is_empty() {
            state.held.insert(symbol, own);
        }
        Ok(())
    }

    /// Check a move-only place that a transfer takes out of its owner.
    fn take_place(
        &self,
        node: &AstNode,
        type_id: Option<CheckedTypeId>,
        want: Want,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<()> {
        let moves = want == Want::Take
            && type_id.is_some_and(|type_id| ownership_moves_on_transfer(self.typed, type_id));
        match self.root_symbol(node).filter(|_| moves) {
            Some(root) => {
                self.empty_payload(node, root, state, live)?;
                let place = (root, &place_fields(node)[..]);
                self.access(state, live, place, Access::Write, node)
            }
            None => Ok(()),
        }
    }

    /// The loans of the last borrow on the way to `place` that lead to it.
    fn linked_loans(
        &mut self,
        place: &'a AstNode,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let Some(lent) = self.type_of(place) else {
            return Ok(Loans::new());
        };
        let mut link = outer_place(place);
        while let Some(outer) = link {
            if self
                .type_of(outer)
                .is_some_and(|type_id| self.borrowed(type_id).is_some())
            {
                break;
            }
            link = outer_place(outer);
        }
        let Some(link) = link.filter(|_| self.borrowed(lent).is_none()) else {
            return Ok(Loans::new());
        };
        let mut loans = match self.root_symbol(link) {
            Some(root) => {
                let mut loans = state.held.get(&root).cloned().unwrap_or_default();
                let field = first_field(link);
                loans.retain(|loan| {
                    let marker = loan.names(root) && loan.span == Span::Owner;
                    !marker && (loan.field.is_none() || loan.field.as_deref() == field)
                });
                untagged(loans)
            }
            None => self.eval(link, None, Want::Read, state, live)?,
        };
        let mut pointees = BTreeSet::from([lent]);
        pointees.extend(apparent_type_id(self.typed, lent).ok());
        retain_led(&mut loans, |loan| self.led_to(&pointees, loan));
        Ok(loans)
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
                    span: Span::Owner,
                    owner: None,
                    lent_type: owner_type,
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
        if mutable {
            self.check_writable(place, true, node)?;
        }
        self.access(state, live, (symbol, &fields), access, node)?;
        let mut loans = match strip_comments(place) {
            AstNode::Identifier { .. } => state.held.get(&symbol).cloned().unwrap_or_default(),
            _ => {
                let mut loans = self.eval(place, None, Want::Read, state, live)?;
                add_loans(&mut loans, self.linked_loans(place, state, live)?);
                loans
            }
        };
        if !mutable {
            for loan in &mut loans {
                loan.mutable = false;
            }
        }
        // What a held borrow leads to is not storage of its holder, which only
        // rests while a mutable one is lent on.
        let span = match self.crossed(place) {
            Some(false) => {
                self.detach(place, &mut loans);
                return Ok(untagged(loans));
            }
            Some(true) if !self.symbol_is_borrowed(symbol) => Span::Copied,
            _ => Span::Owner,
        };
        loans.push(Loan {
            span,
            lent_type: self.type_of(place).or_else(|| self.symbol_type(symbol)),
            ..self.loan(symbol, fields, mutable, origin)
        });
        Ok(untagged(loans))
    }

    fn eval_ownership(
        &mut self,
        node: &'a AstNode,
        options: &[OwnershipOption],
        operand: &'a AstNode,
        slot: Option<CheckedTypeId>,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let has = |option| options.contains(&option);
        if has(OwnershipOption::Borrow) {
            return self.borrow(node, operand, has(OwnershipOption::Mutable), state, live);
        }
        let consumes = has(OwnershipOption::Move) || has(OwnershipOption::Finalize);
        if !consumes {
            let mut loans = self.eval(operand, None, Want::Read, state, live)?;
            // Without a borrowed slot, a copy of a borrow is a copy of its value.
            let place = self.type_of(operand);
            if slot.is_some() || place.is_none_or(|place| self.borrowed(place).is_none()) {
                self.copy_out(operand, slot, &mut loans, state, live)?;
            }
            return Ok(loans);
        }
        let loans = match (self.local_symbol(operand), self.root_symbol(operand)) {
            (Some(symbol), _) => {
                self.empty_payload(operand, symbol, state, live)?;
                self.access(state, live, (symbol, &[]), Access::Move, node)?;
                state.held.remove(&symbol).unwrap_or_default()
            }
            (None, Some(root)) => {
                self.empty_payload(operand, root, state, live)?;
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
                let sent = untagged(loans.clone());
                self.temporaries.push(loans.clone());
                let outcome = self.eval(right, None, Want::Read, state, live);
                self.temporaries.pop();
                add_loans(&mut loans, outcome?);
                if let Some(channel) = self.root_symbol(right) {
                    let into = (Overwrite::Nothing, Reached::Behind(None));
                    self.store(state, channel, sent, into, left)?;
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
                // A number is read at once, and reads do not disturb each other.
                let is_number = self.reads_number(left);
                if is_number || only_reads(right) {
                    self.temporaries.push(Loans::new());
                } else {
                    self.temporaries.push(loans.clone());
                }
                let other = self.eval(right, None, Want::Read, state, live);
                self.temporaries.pop();
                add_loans(&mut loans, other?);
                let combines = matches!(op, BinaryOperator::Add) && !is_number;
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
        task: bool,
        state: &mut State,
        live: &Live<'_>,
    ) -> Checked<Loans> {
        let mut loans = Loans::new();
        for capture in captures {
            let (Some(symbol), Some(operation)) = (self.captured_local(capture), capture.operation)
            else {
                continue;
            };
            if operation == OwnershipOption::Move {
                self.empty_holders(capture.syntax_id, symbol, node, state, live)?;
            }
            let mut held = state.held.get(&symbol).cloned().unwrap_or_default();
            let carries = self
                .symbol_type(symbol)
                .filter(|type_id| self.borrowed(*type_id).is_none())
                .is_some_and(|type_id| self.carries(type_id) != (false, false));
            if carries && !task && operation != OwnershipOption::Borrow {
                let message = format!(
                    "a routine value cannot capture '{name}', which holds a mutable borrow or a sender that every call would share; observe it with '{name}[bor]', or pass it as a parameter",
                    name = capture.name
                );
                return Err(match self.origin(node) {
                    Some(origin) => {
                        TypecheckError::with_origin(TypecheckErrorKind::Ownership, message, origin)
                    }
                    None => TypecheckError::new(TypecheckErrorKind::Ownership, message),
                });
            }
            let shared = self
                .symbol_type(symbol)
                .and_then(|type_id| self.borrowed(type_id))
                .is_some_and(|(_, mutable)| mutable);
            if shared && !task && operation != OwnershipOption::Borrow {
                loans.push(Loan {
                    span: Span::Copied,
                    ..self.loan(symbol, Vec::new(), true, self.origin(node))
                });
            }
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
                    for loan in &mut held {
                        loan.mutable = loan.mutable && mutable;
                    }
                }
                _ => {
                    let access = if shared {
                        Access::Borrow { mutable: true }
                    } else {
                        Access::Read
                    };
                    self.access(state, live, (symbol, &[]), access, node)?;
                }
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
                    let loans = self.keep(loans, self.error_type);
                    self.leave(loans, true, state)?;
                }
                if args.is_empty() {
                    self.leave(Loans::new(), true, state)?;
                }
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
                    if name == "panic" {
                        self.leave(Loans::new(), false, state)?;
                    }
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
                        open: constraint,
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
        self.check_writable(object, true, node)?;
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
        let reached = if self.behind_borrow(object) {
            Reached::Behind(first_field(object))
        } else {
            Reached::Holder
        };
        if !self.symbol_is_borrowed(root) || !stored.is_empty() {
            self.store(state, root, stored, (overwrite, reached), node)?;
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
        let mut operands: Vec<Operand<'_>> = Vec::new();
        let outcome = (|| {
            for (index, arg) in args.iter().enumerate() {
                let mut later: Vec<&AstNode> = args[index + 1..].iter().collect();
                later.extend(receiver.as_ref().map(|receiver| receiver.object));
                let rest = Live {
                    rest: Rest::Nodes(later),
                    next: Some(live),
                };
                let slot = self.argument_slot(signature, index, arg);
                // A plain read is over before the call uses the other loans.
                let rests = slot.is_some_and(|slot| is_plain_read(self.typed, slot, arg));
                let resting = match rests {
                    true => self.temporaries.split_off(depth),
                    false => Vec::new(),
                };
                let loans = self.eval(arg, slot, Want::Take, state, &rest);
                self.temporaries.extend(resting);
                let loans = loans?;
                let loans = self.keep(loans, slot);
                let value = match strip_comments(arg) {
                    AstNode::NamedArgument { value, .. } => value,
                    _ => arg,
                };
                let lent = ownership(value).map_or(value, |(_, operand)| operand);
                self.temporaries.push(loans.clone());
                operands.push(Operand {
                    node: lent,
                    root: self.root_symbol(lent),
                    slot,
                    loans,
                    param: Self::argument_param(signature, index, arg),
                    receives: false,
                });
            }
            if let Some(receiver) = &receiver {
                let loans = self.eval_receiver(receiver, state, live)?;
                let lent = ownership(receiver.object).map_or(receiver.object, |(_, place)| place);
                operands.push(Operand {
                    node: lent,
                    root: self.root_symbol(lent),
                    slot: receiver.type_id.or_else(|| self.type_of(lent)),
                    loans,
                    param: None,
                    receives: !receiver.open,
                });
            }
            Ok(())
        })();
        self.temporaries.truncate(depth);
        outcome?;

        let open = receiver.as_ref().is_some_and(|receiver| receiver.open);
        for (index, sink) in operands.iter().enumerate() {
            self.check_open(callee, sink)?;
            let mut given = Loans::new();
            for (other, operand) in operands.iter().enumerate() {
                if other != index && !self.leaves_apart(callee, sink, operand) {
                    add_loans(&mut given, untagged(operand.loans.clone()));
                }
            }
            given.retain(|loan| loan.span != Span::Sender);
            self.tie_knot(callee, sink, state);
            let receives = open && index + 1 == operands.len();
            let generic = [sink.slot, self.type_of(sink.node)]
                .into_iter()
                .flatten()
                .any(|type_id| self.is_generic(type_id));
            if !given.is_empty() && (receives || generic) {
                self.hand_to_open(&given, false);
            }
            self.hand_over(state, sink, given)?;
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
            return self.eval(object, receiver.type_id, want, state, live);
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
        let arms = Live {
            rest: Rest::Arms {
                cases,
                default,
                tested: false,
            },
            next: Some(live),
        };
        let binders: Vec<SymbolId> = cases
            .iter()
            .filter_map(|case| self.pattern_binder(case))
            .collect();
        let looks = !is_borrow(selector)
            && binders
                .iter()
                .any(|binder| self.typed.payload_view(*binder).is_some());
        let mut selected = if looks {
            self.borrow(selector, selector, false, state, &arms)?
        } else {
            self.eval(selector, None, Want::Read, state, &arms)?
        };
        if !binders.is_empty() {
            self.copy_out(selector, None, &mut selected, state, live)?;
        }
        let mut result = Loans::new();
        let mut paths = Vec::new();
        for (index, case) in cases.iter().enumerate() {
            let (condition, body) = case_parts(case);
            let binder = self.pattern_binder(case);
            if let (None, Some(condition)) = (binder, condition) {
                let ahead = Live {
                    rest: Rest::Arms {
                        cases: &cases[index..],
                        default,
                        tested: true,
                    },
                    next: Some(live),
                };
                self.eval(condition, None, Want::Read, state, &ahead)?;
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
            let mut loans = self.eval(iterable, None, Want::Read, state, live)?;
            self.copy_out(iterable, None, &mut loans, state, live)?;
            binder = self
                .scope_binder(syntax_id, var)
                .map(|symbol| (symbol, untagged(loans)));
        }
        let endless = condition.is_always_true();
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
            self.breaks.push((self.frames.len(), Vec::new()));
            let mut current = head.clone();
            if let Some(test) = loop_test(condition) {
                let ahead = Live {
                    rest: Rest::Round { condition, body },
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
            exits.extend(
                self.breaks
                    .pop()
                    .map(|(_, paths)| paths)
                    .unwrap_or_default(),
            );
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
        self.check_writable(target, false, target)?;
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
            (Some(_), false, Some(field)) => (Some(Access::Write), Overwrite::Field(field)),
            (Some(_), _, _) => (Some(Access::Write), Overwrite::Nothing),
            (None, true, _) => (Some(Access::Replace), Overwrite::All),
            (None, false, Some(field)) => (Some(Access::Write), Overwrite::Field(field)),
            (None, false, None) => (Some(Access::Write), Overwrite::Nothing),
        };
        if let Some(access) = access {
            let place = (root, &place_fields(target)[..]);
            self.access(state, live, place, access, target)?;
            let own = loans.iter().find(|loan| {
                loan.owner == Some(root) && !loan.rests_in(root) && loan.overlaps(place.1)
            });
            if let Some(loan) = own {
                let message = format!(
                    "cannot assign to '{name}' a value that borrows from '{name}'; the assignment replaces what it borrows",
                    name = place_text(target)
                );
                let kind = TypecheckErrorKind::OwnerBorrowed;
                return Err(self.error(kind, message, target, loan, "borrow created here"));
            }
        }
        let written = matches!(access, Some(Access::Write))
            && (whole || outer_place(target).is_some_and(|outer| self.behind_borrow(outer)));
        let reached = if written {
            Reached::Behind(first_field(target))
        } else {
            Reached::Holder
        };
        self.store(state, root, loans, (overwrite, reached), target)
    }
}

/// The receiver operand of a routine method call.
struct Receiver<'a> {
    object: &'a AstNode,
    method: &'a str,
    type_id: Option<CheckedTypeId>,
    /// Whether an owned receiver is transferred to the callee.
    consumed: bool,
    /// Whether the receiver's type is chosen by the caller of the routine.
    open: bool,
}
