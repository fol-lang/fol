pub mod access;
pub mod bindings;
pub mod calls;
pub mod containers;
pub mod controlflow;
pub mod globals;
pub mod helpers;
pub mod literals;
mod loan_ends;
pub(crate) mod logic;
pub mod operators;
pub(crate) mod payloads;
pub(crate) mod places;
pub(crate) mod recovery;
pub mod references;

use crate::{
    decls,
    shares::{self, RootItem, RootKey},
    CheckedType, CheckedTypeId, RecoverableCallEffect, RoutineType, TypecheckError,
    TypecheckErrorKind, TypecheckResult, TypedProgram,
};
use fol_intrinsics::{select_intrinsic, IntrinsicSurface};
use fol_parser::ast::{
    AstNode, CallSurface, ChannelEndpoint, FolType, OwnershipOption, ParsedSourceUnitKind,
    UnaryOperator,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) use helpers::loop_body_scope;
use helpers::{
    binding_kind_for, describe_type, ensure_assignable, ensure_assignable_target, internal_error,
    node_origin, origin_for, plain_value_expr, unsupported_node_surface, with_node_origin,
};

#[derive(Debug, Clone, Copy)]
pub(crate) enum ErrorCallMode {
    Propagate,
    Observe,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TypeContext {
    pub(crate) source_unit_id: SourceUnitId,
    pub(crate) scope_id: ScopeId,
    pub(crate) routine_return_type: Option<CheckedTypeId>,
    pub(crate) routine_error_type: Option<CheckedTypeId>,
    pub(crate) error_call_mode: ErrorCallMode,
    /// Syntax id of the direct call whose arguments will cross a spawn/async
    /// task boundary. Keeping the exact id prevents nested calls inside task
    /// arguments from being mistaken for asynchronous calls themselves.
    pub(crate) processor_task_call: Option<fol_parser::ast::SyntaxNodeId>,
    /// True only while an argument is being passed from one `mux[T]`
    /// parameter to another. Every other whole-value use stays forbidden.
    pub(crate) allow_mutex_handle: bool,
    /// Exact body scope of the innermost repeating loop, which a `break` leaves.
    pub(crate) repeating_loop_scope: Option<ScopeId>,
    /// True while typing a dfr/edf body. Mutex guard transitions are lexical
    /// today and cannot be replayed safely when deferred execution runs.
    pub(crate) inside_deferred_block: bool,
    /// True specifically inside error-only `edf` cleanup. Eventual ownership
    /// cannot be mutated there because the body does not run on normal exits.
    pub(crate) inside_error_deferred_block: bool,
    /// True only while typing the receiver of a field access, i.e. the `job`
    /// in `job.field`. A partially moved aggregate may still be projected for a
    /// surviving field, so the whole-value "partially moved" rejection is
    /// suppressed here and enforced only for genuine whole-value reads.
    pub(crate) field_projection_root: bool,
    /// True while typing the place that a borrow lends.
    pub(crate) lends_place: bool,
    /// True only while typing the `job` in a lent `job.field` when no other
    /// loan covers that field.
    pub(crate) reads_unlent_field: bool,
    /// True only while typing an anonymous routine that is the direct task of
    /// a spawn. Direct-spawn captures thread as one-shot task arguments;
    /// value-position captures build a callable-many-times closure environment
    /// with stricter rules.
    pub(crate) direct_spawn_anonymous: bool,
    /// True only while typing an anonymous routine that is the whole
    /// initializer of a local binding. Borrowed closure captures are legal
    /// only there: the closure is a local, nonescaping value whose loans are
    /// tied to the enclosing scope (V3_MEM section 5.3).
    pub(crate) direct_binding_anonymous: bool,
    /// True while typing a statement whose value nothing takes. The arms of
    /// such a `when` need no common type.
    pub(crate) discards_value: bool,
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TypedExpr {
    pub(crate) value_type: Option<CheckedTypeId>,
    pub(crate) recoverable_effect: Option<RecoverableCallEffect>,
}

impl TypedExpr {
    pub(crate) fn none() -> Self {
        Self {
            value_type: None,
            recoverable_effect: None,
        }
    }

    pub(crate) fn value(value_type: CheckedTypeId) -> Self {
        Self {
            value_type: Some(value_type),
            recoverable_effect: None,
        }
    }

    pub(crate) fn maybe_value(value_type: Option<CheckedTypeId>) -> Self {
        Self {
            value_type,
            recoverable_effect: None,
        }
    }

    pub(crate) fn with_optional_effect(mut self, effect: Option<RecoverableCallEffect>) -> Self {
        self.recoverable_effect = effect;
        self
    }

    pub(crate) fn is_never(self, typed: &TypedProgram) -> bool {
        self.value_type == Some(typed.builtin_types().never)
    }

    pub(crate) fn required_value(
        self,
        message: impl Into<String>,
    ) -> Result<CheckedTypeId, TypecheckError> {
        self.value_type.ok_or_else(|| {
            TypecheckError::new(TypecheckErrorKind::InvalidInput, message)
                .with_ending("; it gives no value, as a call of a routine without a result")
        })
    }
}

pub fn type_program(typed: &mut TypedProgram) -> TypecheckResult<()> {
    let resolved = typed.shared_resolved();
    let syntax = resolved.syntax();

    // The other declarations come before the routines, which can use what they
    // infer whatever file they stand in.
    let mut values = Vec::new();
    let mut routines = Vec::new();
    for (source_unit_index, source_unit) in syntax.source_units.iter().enumerate() {
        if source_unit.kind == ParsedSourceUnitKind::Build {
            continue;
        }
        let unit = SourceUnitId(source_unit_index);
        for item in &source_unit.items {
            if item.node.is_erased_declaration() {
                continue;
            }
            match is_routine_declaration(&item.node) {
                true if syntax.syntax_index.left_out(item.node_id).is_some() => {}
                true => routines.push(RootItem { unit, item }),
                false => values.push(RootItem { unit, item }),
            }
        }
    }
    let mut found = type_root_items(typed, &values);
    let shares = shares::split(routines, |unit| syntax.syntax_index.unit_len(unit.0));
    found.extend(shares::check_shares(typed, shares, type_root_items));
    found.sort_by_key(|(place, _)| *place);
    let mut errors: Vec<TypecheckError> = Vec::new();
    for (_, error) in found {
        if !errors.contains(&error) {
            errors.push(error);
        }
    }

    if errors.is_empty() {
        if let Err(error) = crate::channel_analysis::validate_endpoint_lifecycles(typed) {
            errors.push(error);
        }
    }

    if errors.is_empty() {
        if let Err(error) = crate::linear_analysis::validate_linear_resources(typed) {
            errors.push(error);
        }
    }

    if errors.is_empty() {
        let (found, facts) = crate::loan_analysis::validate_loans(typed);
        errors.extend(found);
        typed.set_body_facts(facts);
    }

    if errors.is_empty() {
        errors.extend(crate::effect_analysis::validate_routine_purity(typed));
    }

    if errors.is_empty() {
        errors.extend(crate::logic_analysis::check_logicals(typed));
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

fn is_routine_declaration(node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => is_routine_declaration(node),
        AstNode::FunDecl { .. } | AstNode::ProDecl { .. } => true,
        _ => false,
    }
}

/// Types declarations at the root of source units, and returns the errors with
/// the places of their declarations.
fn type_root_items(
    typed: &mut TypedProgram,
    items: &[RootItem<'_>],
) -> Vec<(RootKey, TypecheckError)> {
    let resolved = typed.shared_resolved();
    let mut errors = Vec::new();
    for &RootItem { unit, item } in items {
        let place = (unit, item.node_id.0);
        let Some(scope_id) = resolved.source_unit(unit).map(|unit| unit.scope_id) else {
            let error = internal_error("resolved source unit disappeared", None);
            errors.push((place, error));
            continue;
        };
        let context = TypeContext {
            source_unit_id: unit,
            scope_id,
            routine_return_type: None,
            routine_error_type: None,
            error_call_mode: ErrorCallMode::Propagate,
            processor_task_call: None,
            allow_mutex_handle: false,
            repeating_loop_scope: None,
            inside_deferred_block: false,
            inside_error_deferred_block: false,
            field_projection_root: false,
            lends_place: false,
            reads_unlent_field: false,
            direct_spawn_anonymous: false,
            direct_binding_anonymous: false,
            discards_value: false,
        };
        if let Err(error) = type_node(typed, &resolved, context, &item.node) {
            let error = crate::decls::locate_at_item(&resolved, item, error);
            recovery::report_statement_error(typed, &resolved, context, &item.node, error);
        }
        let reported = typed.take_reported_errors().into_iter();
        let located = reported.map(|error| crate::decls::locate_at_item(&resolved, item, error));
        errors.extend(located.map(|error| (place, error)));
    }
    errors
}

pub(crate) fn type_node(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
) -> Result<TypedExpr, TypecheckError> {
    type_node_with_expectation(typed, resolved, context, node, None)
}

/// Type a `channel[tx]` / `channel[rx]` endpoint access.
///
/// `channel[tx]` yields a first-class, clone-capable `chn[tx, T]` sender value.
/// `channel[rx]` is normally a blocking receive yielding `opt[T]`; but when the
/// expected type is a `chn[rx, T]` receiver value and the source is a full
/// channel, it instead transfers the channel's unique receiver as that
/// first-class move-only value (V3_MEM §8.2). Receiving from a moved receiver
/// value (`receiver[rx]`) is again an `opt[T]` blocking receive.
#[allow(clippy::too_many_arguments)]
fn type_channel_access(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    channel: &AstNode,
    endpoint: &ChannelEndpoint,
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    if !typed.capability_model().supports_processor() {
        return Err(unsupported_node_surface(
            resolved,
            node,
            "channel endpoint access requires hosted std support; declare the bundled internal standard dependency",
        ));
    }
    helpers::require_direct_channel_binding(resolved, context.scope_id, channel)?;
    if matches!(endpoint, ChannelEndpoint::Rx) {
        reject_sender_capture_receive(typed, resolved, channel)?;
    }
    let channel_raw = type_node(typed, resolved, context, channel)?;
    let channel_type = plain_value_expr(
        typed,
        context,
        channel_raw,
        node_origin(resolved, channel),
        "channel endpoint receiver",
    )?
    .required_value("channel endpoint receiver does not have a type")?;
    let element_type = match endpoint {
        ChannelEndpoint::Tx => helpers::channel_element_type(typed, channel_type)?,
        ChannelEndpoint::Rx => helpers::channel_receiver_element_type(typed, channel_type)?,
    };
    match endpoint {
        ChannelEndpoint::Tx => Ok(TypedExpr::value(
            typed
                .type_table_mut()
                .intern(CheckedType::ChannelSender { element_type }),
        )),
        ChannelEndpoint::Rx => {
            // A `chn[rx, T]`-typed context over a full channel transfers the
            // unique receiver as a first-class value; otherwise this is a
            // blocking receive shell.
            let source_is_full_channel = matches!(
                helpers::apparent_type_id(typed, channel_type)
                    .ok()
                    .and_then(|apparent| typed.type_table().get(apparent)),
                Some(CheckedType::Channel { .. })
            );
            if source_is_full_channel && expected_is_channel_receiver(typed, expected_type) {
                bindings::track_value_transfer(
                    typed,
                    resolved,
                    context,
                    Some(channel),
                    channel_type,
                )?;
                Ok(TypedExpr::value(
                    typed
                        .type_table_mut()
                        .intern(CheckedType::ChannelReceiver { element_type }),
                ))
            } else {
                // A blocking receive is a shell: `opt[T]` whose present branch
                // owns a fresh payload and whose `nil` means every sender has
                // closed (V3_MEM §8.2). It blocks, so a live guard value cannot
                // cross it (V3_MEM §8.3).
                helpers::reject_bound_guard_boundary(
                    typed,
                    "blocking receive",
                    node_origin(resolved, node),
                )?;
                Ok(TypedExpr::value(typed.type_table_mut().intern(
                    CheckedType::Optional {
                        inner: element_type,
                    },
                )))
            }
        }
    }
}

fn expected_is_channel_receiver(
    typed: &TypedProgram,
    expected_type: Option<CheckedTypeId>,
) -> bool {
    let Some(expected_type) = expected_type else {
        return false;
    };
    let Ok(apparent) = helpers::apparent_type_id(typed, expected_type) else {
        return false;
    };
    matches!(
        typed.type_table().get(apparent),
        Some(CheckedType::ChannelReceiver { .. })
    )
}

pub(crate) fn reject_sender_capture_receive(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    channel: &AstNode,
) -> Result<(), TypecheckError> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        name,
    } = helpers::strip_comments(channel)
    else {
        return Ok(());
    };
    let sender_only = resolved
        .reference_at(*syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
        .and_then(|symbol| typed.typed_symbol(symbol))
        .is_some_and(|symbol| symbol.is_channel_sender_capture);
    if !sender_only {
        return Ok(());
    }
    Err(unsupported_node_surface(
        resolved,
        channel,
        format!(
            "captured endpoint '{name}[tx]' is sender-only; keep '{name}[rx]' in the owning receiving routine"
        ),
    ))
}

pub(crate) fn reject_direct_spawn_channel_receiver(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    task: &AstNode,
) -> Result<(), TypecheckError> {
    let (target, name) = match helpers::strip_comments(task) {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            name,
            ..
        } => (
            resolved
                .reference_at(*syntax_id, ReferenceKind::FunctionCall)
                .and_then(|reference| reference.resolved),
            name.clone(),
        ),
        AstNode::QualifiedFunctionCall { path, .. } => {
            let Some(syntax_id) = path.syntax_id() else {
                return Ok(());
            };
            (
                resolved
                    .reference_at(syntax_id, ReferenceKind::QualifiedFunctionCall)
                    .and_then(|reference| reference.resolved),
                path.joined(),
            )
        }
        AstNode::MethodCall {
            syntax_id: Some(syntax_id),
            method,
            ..
        } => (typed.method_call_target(*syntax_id), method.clone()),
        _ => return Ok(()),
    };
    let receiver_params = target
        .and_then(|symbol| typed.typed_symbol(symbol))
        .map(|symbol| &symbol.channel_receiver_params);
    if receiver_params.is_none_or(|params| params.is_empty()) {
        return Ok(());
    }
    Err(unsupported_node_surface(
        resolved,
        task,
        format!(
            "routine '{name}' receives from a channel and cannot be spawned directly; keep the single receiver in the owning routine and spawn sender-only producers"
        ),
    ))
}

pub(crate) fn require_named_processor_call_target(
    resolved: &ResolvedProgram,
    task: &AstNode,
    surface: &str,
) -> Result<(), TypecheckError> {
    let (syntax_id, reference_kind) = match helpers::strip_comments(task) {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            ..
        } => (*syntax_id, ReferenceKind::FunctionCall),
        AstNode::QualifiedFunctionCall { path, .. } => {
            let Some(syntax_id) = path.syntax_id() else {
                return Ok(());
            };
            (syntax_id, ReferenceKind::QualifiedFunctionCall)
        }
        _ => return Ok(()),
    };
    let target_kind = resolved
        .reference_at(syntax_id, reference_kind)
        .and_then(|reference| reference.resolved)
        .and_then(|symbol| resolved.symbol(symbol))
        .map(|symbol| symbol.kind);
    if target_kind.is_none() || target_kind == Some(SymbolKind::Routine) {
        return Ok(());
    }
    Err(unsupported_node_surface(
        resolved,
        task,
        format!(
            "{surface} requires a direct call to a named routine declaration; indirect routine values, stored anonymous routines, and routine parameters are not supported"
        ),
    ))
}

fn processor_call_syntax_id(task: &AstNode) -> Option<fol_parser::ast::SyntaxNodeId> {
    match helpers::strip_comments(task) {
        AstNode::FunctionCall { syntax_id, .. } => *syntax_id,
        AstNode::QualifiedFunctionCall { path, .. } => path.syntax_id(),
        _ => None,
    }
}

pub(crate) fn apply_spawn_argument_boundary(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    task: &AstNode,
    detached: bool,
) -> Result<(), TypecheckError> {
    let task = helpers::strip_comments(task);

    // Ordinary call typing has already inferred and recorded the concrete
    // signature for direct calls. Re-bind the arguments here so omitted
    // defaults cross exactly the same processor boundary as explicit values.
    // Reading the instantiated signature also distinguishes a safe concrete
    // generic call from forwarding an unresolved generic value.
    let direct_call: Option<(_, Cow<'_, str>, &[AstNode])> = match task {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            name,
            args,
            ..
        } => Some((*syntax_id, Cow::Borrowed(name.as_str()), args.as_slice())),
        AstNode::QualifiedFunctionCall { path, args, .. } => path
            .syntax_id()
            .map(|syntax_id| (syntax_id, Cow::Owned(path.joined()), args.as_slice())),
        _ => None,
    };
    if let Some((syntax_id, name, args)) = direct_call {
        if let Some(signature) = typed.call_signature(syntax_id).cloned() {
            let bound_args = calls::bind_call_arguments(
                &signature,
                args,
                name.as_ref(),
                node_origin(resolved, task),
                true,
                true,
            )?;
            for (index, (parameter_type, bound_arg)) in
                signature.params.iter().zip(bound_args.iter()).enumerate()
            {
                let boundary_value = match bound_arg {
                    calls::BoundCallArg::Explicit(arg)
                    | calls::BoundCallArg::VariadicUnpack(arg) => Some(*arg),
                    calls::BoundCallArg::VariadicPack(args) => args.first().copied(),
                    calls::BoundCallArg::Default => {
                        signature.param_defaults.get(index).and_then(Option::as_ref)
                    }
                }
                .unwrap_or(task);
                validate_processor_boundary_type(
                    typed,
                    resolved,
                    *parameter_type,
                    boundary_value,
                    detached,
                )?;
            }
        }
    }

    let mut boundary_values = Vec::new();
    match task {
        AstNode::FunctionCall { args, .. } | AstNode::QualifiedFunctionCall { args, .. } => {
            boundary_values.extend(args);
        }
        AstNode::MethodCall { object, args, .. } => {
            boundary_values.push(object.as_ref());
            boundary_values.extend(args);
        }
        _ => return Ok(()),
    };
    for arg in boundary_values {
        let arg = match helpers::strip_comments(arg) {
            AstNode::NamedArgument { value, .. } => helpers::strip_comments(value),
            other => other,
        };
        let syntax_id = arg.syntax_id();
        let resolved_reference = syntax_id
            .and_then(|syntax_id| resolved.reference_at(syntax_id, ReferenceKind::Identifier));
        let resolved_type = resolved_reference
            .and_then(|reference| typed.typed_reference(reference.id))
            .and_then(|reference| reference.resolved_type)
            .or_else(|| {
                syntax_id
                    .and_then(|syntax_id| typed.typed_node(syntax_id))
                    .and_then(|node| node.inferred_type)
            });
        let Some(resolved_type) =
            payloads::viewed_payload_type(typed, resolved, arg).or(resolved_type)
        else {
            continue;
        };
        if let Some(blocker) = helpers::crossing_blocker(typed, resolved_type) {
            return Err(with_node_origin(
                resolved,
                arg,
                TypecheckErrorKind::Ownership,
                blocker.refusal(),
            ));
        }
        if matches!(
            typed.type_table().get(resolved_type),
            Some(CheckedType::Owned { .. })
        ) {
            if let (Some(symbol), Some(origin)) = (
                resolved_reference.and_then(|reference| reference.resolved),
                node_origin(resolved, arg),
            ) {
                typed.mark_binding_moved(symbol, origin);
            }
        }
    }
    Ok(())
}

fn validate_processor_boundary_type(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    type_id: CheckedTypeId,
    value: &AstNode,
    detached: bool,
) -> Result<(), TypecheckError> {
    let message = if detached && helpers::type_is_eventual(typed, type_id) {
        Some(DETACHED_EVENTUAL)
    } else {
        helpers::crossing_blocker(typed, type_id).map(helpers::CrossingBlocker::refusal)
    };
    let Some(message) = message else {
        return Ok(());
    };
    Err(with_node_origin(
        resolved,
        value,
        TypecheckErrorKind::Ownership,
        message,
    ))
}

const DETACHED_EVENTUAL: &str = "an eventual handle cannot enter a detached task ('[spn, det]') because it is bound to its parent scope; await it first, or spawn a scoped '[spn]' task instead";

/// Refuse a value capture that would hand an eventual to a detached task.
fn reject_detached_eventual_captures(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    task: &AstNode,
) -> Result<(), TypecheckError> {
    let (AstNode::AnonymousFun { captures, .. } | AstNode::AnonymousPro { captures, .. }) =
        helpers::strip_comments(task)
    else {
        return Ok(());
    };
    for capture in captures {
        let holds_eventual = outer_capture_symbol(resolved, context, &capture.name)
            .and_then(|symbol| typed.typed_symbol(symbol))
            .and_then(|symbol| symbol.declared_type)
            .is_some_and(|type_id| helpers::type_is_eventual(typed, type_id));
        if holds_eventual {
            return Err(capture_error(
                resolved,
                task,
                capture,
                TypecheckErrorKind::Ownership,
                DETACHED_EVENTUAL,
            ));
        }
    }
    Ok(())
}

fn reject_unsupported_spawn_task_surface(
    resolved: &ResolvedProgram,
    task: &AstNode,
) -> Result<(), TypecheckError> {
    match helpers::strip_comments(task) {
        AstNode::FunctionCall {
            surface: CallSurface::Plain,
            ..
        }
        | AstNode::QualifiedFunctionCall { .. } => Ok(()),
        AstNode::AnonymousFun { params, .. } | AstNode::AnonymousPro { params, .. }
            if params.is_empty() =>
        {
            Ok(())
        }
        AstNode::AnonymousFun { .. } | AstNode::AnonymousPro { .. } => Err(unsupported_node_surface(
            resolved,
            task,
            "a directly spawned anonymous routine cannot declare call parameters",
        )),
        _ => Err(unsupported_node_surface(
            resolved,
            task,
            "spawn requires a direct named routine call or a zero-parameter anonymous routine; method calls and other expressions are not supported",
        )),
    }
}

pub(crate) fn type_node_with_expectation(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    // Expression typing recurses with the AST; debug frames here are large
    // enough that ~18 nesting levels exhaust a 2 MB worker-thread stack.
    // Grow the stack in segments.
    // Every error leaving this node without a syntax origin is located at the
    // node itself, so diagnostics about origin-less operands (bare literals,
    // ranges, container literals) still carry a file, line and column.
    let result = fol_stack::maybe_grow(256 * 1024, 4 * 1024 * 1024, || {
        type_node_with_expectation_inner(typed, resolved, context, node, expected_type)
    })
    .map_err(|error| locate_error_at_node(resolved, node, error))?;
    if let Some(type_id) = result.value_type {
        helpers::reject_embedded_full_channel_for_node(typed, resolved, type_id, node)?;
    }
    Ok(result)
}

fn locate_error_at_node(
    resolved: &ResolvedProgram,
    node: &AstNode,
    error: TypecheckError,
) -> TypecheckError {
    if error.origin().is_some() {
        return error;
    }
    match node_origin(resolved, node) {
        Some(origin) => error.with_fallback_origin(origin),
        None => error,
    }
}

fn type_node_with_expectation_inner(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    expected_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let context = TypeContext {
        discards_value: context.discards_value
            && matches!(node, AstNode::Commented { .. } | AstNode::When { .. }),
        lends_place: context.lends_place
            && matches!(
                node,
                AstNode::Commented { .. }
                    | AstNode::Identifier { .. }
                    | AstNode::QualifiedIdentifier { .. }
                    | AstNode::FieldAccess { .. }
                    | AstNode::IndexAccess { .. }
                    | AstNode::PatternAccess { .. }
            ),
        ..context
    };
    match node {
        AstNode::Comment { .. } => Ok(TypedExpr::none()),
        AstNode::Commented { node, .. } => {
            type_node_with_expectation(typed, resolved, context, node, expected_type)
        }
        AstNode::BinaryOp { op, left, right } => {
            operators::type_binary_op(typed, resolved, context, op, left, right, expected_type)
        }
        AstNode::UnaryOp { op, operand } => {
            operators::type_unary_op(typed, resolved, context, node, op, operand, expected_type)
        }
        AstNode::OwnershipOp {
            options, operand, ..
        } => operators::type_ownership_op(
            typed,
            resolved,
            context,
            node,
            options,
            operand,
            expected_type,
        ),
        AstNode::ChannelAccess { channel, endpoint } => type_channel_access(
            typed,
            resolved,
            context,
            node,
            channel,
            endpoint,
            expected_type,
        ),
        AstNode::VarDecl {
            name,
            type_hint: _,
            value,
            options,
            ..
        }
        | AstNode::LabDecl {
            name,
            type_hint: _,
            value,
            options,
            ..
        } => {
            let _ = bindings::type_binding_initializer(
                typed,
                resolved,
                context,
                name,
                value.as_deref(),
                binding_kind_for(node),
                options
                    .iter()
                    .any(|option| matches!(option, fol_parser::ast::VarOption::New)),
                options
                    .iter()
                    .any(|option| matches!(option, fol_parser::ast::VarOption::Borrowing)),
                options
                    .iter()
                    .any(|option| matches!(option, fol_parser::ast::VarOption::Mutable)),
            )?;
            Ok(TypedExpr::none())
        }
        AstNode::Literal(literal) => Ok(TypedExpr::value(literals::type_literal(
            typed,
            resolved,
            node,
            literal,
            expected_type,
        )?)),
        AstNode::ContainerLiteral {
            container_type,
            elements,
        } => literals::type_container_literal(
            typed,
            resolved,
            context,
            container_type.clone(),
            elements,
            literals::expected_shell_payload(typed, expected_type),
        ),
        AstNode::RecordInit {
            syntax_id,
            fields,
        } => {
            let expected_type = literals::expected_shell_payload(typed, expected_type);
            if let (Some(syntax_id), Some(expected_type)) = (*syntax_id, expected_type) {
                typed.record_node_type(syntax_id, context.source_unit_id, expected_type)?;
            }
            bindings::type_record_init(typed, resolved, context, fields, expected_type)
        }
        AstNode::Identifier { name, syntax_id } => {
            if !context.field_projection_root {
                references::reject_name_of_a_type(resolved, name, *syntax_id)?;
            }
            references::type_identifier_reference(typed, resolved, context, name, *syntax_id)
        }
        AstNode::QualifiedIdentifier { path } => {
            if !context.field_projection_root {
                references::reject_name_of_a_type(resolved, &path.joined(), path.syntax_id())?;
            }
            references::type_qualified_identifier_reference(
                typed,
                resolved,
                context,
                path,
                expected_type,
            )
        }
        AstNode::AsyncStage => Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            if typed.capability_model().supports_processor() {
                "async is a pipe stage and must appear as call() | async"
            } else {
                "async pipe stages require hosted std support; declare the bundled internal standard dependency"
            },
        )),
        AstNode::AwaitStage => Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            if typed.capability_model().supports_processor() {
                "await is a pipe stage and must appear as eventual | await"
            } else {
                "await pipe stages require hosted std support; declare the bundled internal standard dependency"
            },
        )),
        AstNode::Spawn { task, detached } => {
            if !typed.capability_model().supports_processor() {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    "spawn requires hosted std support; declare the bundled internal standard dependency",
                ));
            }
            require_named_processor_call_target(resolved, task, "spawn")?;
            reject_direct_spawn_channel_receiver(typed, resolved, task)?;
            helpers::reject_bound_guard_boundary(typed, "spawn", node_origin(resolved, node))?;
            let observed = type_node_with_expectation(
                typed,
                resolved,
                TypeContext {
                    error_call_mode: ErrorCallMode::Observe,
                    processor_task_call: processor_call_syntax_id(task),
                    direct_spawn_anonymous: matches!(
                        helpers::strip_comments(task),
                        AstNode::AnonymousFun { .. }
                            | AstNode::AnonymousPro { .. }
                    ),
                    ..context
                },
                task,
                None,
            )?;
            // Method targets are selected by call typing, so their channel
            // receiver effect can only be checked after the task is typed.
            reject_direct_spawn_channel_receiver(typed, resolved, task)?;
            let anonymous_recoverable = matches!(
                helpers::strip_comments(task),
                AstNode::AnonymousFun { .. }
                    | AstNode::AnonymousPro { .. }
            ) && observed
                .value_type
                .and_then(|type_id| typed.type_table().get(type_id))
                .is_some_and(|typ| {
                    matches!(typ, CheckedType::Routine(signature) if signature.error_type.is_some())
                });
            if observed.recoverable_effect.is_some() || anonymous_recoverable {
                return Err(node_origin(resolved, node).map_or_else(
                    || TypecheckError::new(
                        TypecheckErrorKind::Unsupported,
                        "a spawn ('[spn]'/'[spn, det]'/'[>]') cannot spawn a recoverable routine because it discards the error; make the callee infallible, or drop the spawn marker and use 'call() | async', then await and handle it",
                    ),
                    |origin| TypecheckError::with_origin(
                        TypecheckErrorKind::Unsupported,
                        "a spawn ('[spn]'/'[spn, det]'/'[>]') cannot spawn a recoverable routine because it discards the error; make the callee infallible, or drop the spawn marker and use 'call() | async', then await and handle it",
                        origin,
                    ),
                ));
            }
            apply_spawn_argument_boundary(typed, resolved, task, *detached)?;
            if *detached {
                reject_detached_eventual_captures(typed, resolved, context, task)?;
            }
            reject_unsupported_spawn_task_surface(resolved, task)?;
            Ok(TypedExpr::none())
        }
        AstNode::FunDecl {
            name,
            syntax_id,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        }
        | AstNode::ProDecl {
            name,
            syntax_id,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        } => {
            if let Some(message) =
                decls::unsupported_routine_param_surface_message(params, typed.capability_model())
            {
                return Err(unsupported_node_surface(resolved, node, message));
            }
            let routine_scope = syntax_id
                .and_then(|syntax_id| resolved.scope_for_syntax(syntax_id))
                .ok_or_else(|| {
                    TypecheckError::new(
                        TypecheckErrorKind::ScopeResolutionFailed,
                        format!("routine '{name}' has no scope mapping in the resolved program"),
                    )
                })?;
            let expected_return_type = match return_type.as_ref() {
                None | Some(FolType::None) => None,
                Some(ty) => Some(decls::lower_type(typed, resolved, routine_scope, ty)?),
            };
            let expected_error_type = error_type
                .as_ref()
                .map(|ty| decls::lower_type(typed, resolved, routine_scope, ty))
                .transpose()?;
            if let Some(syntax_id) = syntax_id {
                typed.record_routine_exit_types(
                    *syntax_id,
                    (expected_return_type, expected_error_type),
                );
            }
            let routine_context = TypeContext {
                source_unit_id: context.source_unit_id,
                scope_id: routine_scope,
                routine_return_type: expected_return_type,
                routine_error_type: expected_error_type,
                error_call_mode: ErrorCallMode::Propagate,
                processor_task_call: None,
                allow_mutex_handle: false,
                repeating_loop_scope: None,
                inside_deferred_block: false,
                inside_error_deferred_block: false,
                field_projection_root: false,
            lends_place: false,
            reads_unlent_field: false,
                direct_spawn_anonymous: false,
                direct_binding_anonymous: false,
                discards_value: false,
            };
            type_routine_param_defaults(typed, resolved, routine_context, params)?;
            let body_type = type_body(typed, resolved, routine_context, body)?;
            if !inquiries.is_empty() {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    helpers::INQUIRY_BOUNDARY,
                ));
            }
            // Functions with a declared return type require explicit 'return' on all paths
            let routine_origin = syntax_id.and_then(|id| origin_for(resolved, id));
            if expected_return_type.is_some() && !body_type.is_never(typed) {
                let err = TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!("routine '{name}' declares a return type but not all code paths use 'return'"),
                );
                return Err(match routine_origin.clone() {
                    Some(o) => err.with_fallback_origin(o),
                    None => err,
                });
            }
            // Functions with T/E must use both 'return' and 'report'
            if expected_error_type.is_some() {
                if !body_contains_return(body) && !body_runs_forever(body) {
                    let err = TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!("routine '{name}' declares an error type — both 'return' and 'report' are required"),
                    );
                    return Err(match routine_origin.clone() {
                        Some(o) => err.with_fallback_origin(o),
                        None => err,
                    });
                }
                if !body_contains_report(body) {
                    let err = TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!("routine '{name}' declares an error type — both 'return' and 'report' are required"),
                    );
                    return Err(match routine_origin {
                        Some(o) => err.with_fallback_origin(o),
                        None => err,
                    });
                }
            }
            if let (Some(syntax_id), Some(type_id)) =
                (syntax_id, expected_return_type.or(body_type.value_type))
            {
                typed.record_node_type(*syntax_id, context.source_unit_id, type_id)?;
            }
            Ok(TypedExpr::none())
        }
        AstNode::AsmDecl {
            syntax_id,
            options,
            name,
            params,
            return_type,
            arms,
            fallback,
            external_file,
            ..
        } => {
            let routine_scope = syntax_id
                .and_then(|syntax_id| resolved.scope_for_syntax(syntax_id))
                .ok_or_else(|| {
                    TypecheckError::new(
                        TypecheckErrorKind::ScopeResolutionFailed,
                        format!("asm routine '{name}' has no scope mapping in the resolved program"),
                    )
                })?;
            let mut param_names = Vec::with_capacity(params.len());
            let mut param_types = Vec::with_capacity(params.len());
            for param in params {
                param_names.push(param.name.clone());
                let mut ty = decls::lower_type(
                    typed,
                    resolved,
                    routine_scope,
                    &param.param_type,
                )?;
                if param.is_borrowable {
                    ty = typed.type_table_mut().intern(CheckedType::Borrowed {
                        inner: ty,
                        mutable: param.is_mutable_borrow,
                        lifetime: None,
                    });
                }
                param_types.push(ty);
            }
            let expected_return_type = match return_type.as_ref() {
                None | Some(FolType::None) => None,
                Some(ty) => Some(decls::lower_type(typed, resolved, routine_scope, ty)?),
            };
            let routine_origin = syntax_id.and_then(|id| origin_for(resolved, id));
            if let Some(ext_path) = external_file {
                crate::asm_check::verify_external_asm_file(ext_path, routine_origin.clone())?;
            } else {
                crate::asm_check::verify_asm_decl_in_scope(
                    typed,
                    resolved,
                    name,
                    options,
                    &param_names,
                    &param_types,
                    expected_return_type,
                    arms,
                    fallback.is_some(),
                    routine_origin.clone(),
                    Some(routine_scope),
                )?;
            }
            if let Some(fb_body) = fallback {
                let routine_context = TypeContext {
                    source_unit_id: context.source_unit_id,
                    scope_id: routine_scope,
                    routine_return_type: expected_return_type,
                    routine_error_type: None,
                    error_call_mode: ErrorCallMode::Propagate,
                    processor_task_call: None,
                    allow_mutex_handle: false,
                    repeating_loop_scope: None,
                    inside_deferred_block: false,
                    inside_error_deferred_block: false,
                    field_projection_root: false,
            lends_place: false,
            reads_unlent_field: false,
                    direct_spawn_anonymous: false,
                    direct_binding_anonymous: false,
                    discards_value: false,
                };
                let body_type = type_body(typed, resolved, routine_context, fb_body)?;
                if expected_return_type.is_some() && !body_type.is_never(typed) {
                    let err = TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!("fallback of asm routine '{name}' declares a return type but not all code paths use 'return'"),
                    );
                    return Err(match routine_origin {
                        Some(o) => err.with_fallback_origin(o),
                        None => err,
                    });
                }
            }
            if let (Some(syntax_id), Some(type_id)) = (syntax_id, expected_return_type) {
                typed.record_node_type(*syntax_id, context.source_unit_id, type_id)?;
            }
            Ok(match expected_return_type {
                Some(ty) => TypedExpr::value(ty),
                None => TypedExpr::none(),
            })
        }
        AstNode::LogDecl { .. } => logic::type_log_decl(typed, resolved, context, node),
        AstNode::ThmDecl { .. } => Err(internal_error(
            "a theorem reached exec typechecking; proof declarations are erased before it",
            node_origin(resolved, node),
        )),
        AstNode::AnonymousFun {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        }
        | AstNode::AnonymousPro {
            syntax_id,
            captures,
            params,
            return_type,
            error_type,
            body,
            inquiries,
            ..
        } => {
            let anonymous_channel_message = "anonymous routine chn[T] parameters are not supported; use a named routine so channel effects can be refined, or capture an existing c[tx] sender explicitly";
            if let Some(message) =
                decls::unsupported_routine_param_surface_message(params, typed.capability_model())
            {
                return Err(unsupported_node_surface(resolved, node, message));
            }
            if params.iter().any(|param| param.is_mutex) {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    "anonymous routines with mux[T] parameters are not supported; use a named routine and call it directly so the mutex ABI remains explicit",
                ));
            }
            if params
                .iter()
                .any(|param| matches!(&param.param_type, FolType::Channel { .. }))
            {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    anonymous_channel_message,
                ));
            }
            for param in params {
                if !anonymous_routine_type_is_lowerable(&param.param_type) {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        "complex type annotation in anonymous routine is not yet supported",
                    ));
                }
            }
            for typ in return_type.as_ref().into_iter().chain(error_type.as_ref()) {
                if !matches!(typ, FolType::None) && !anonymous_routine_type_is_lowerable(typ) {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        "complex type annotation in anonymous routine is not yet supported",
                    ));
                }
            }
            let routine_scope = syntax_id
                .and_then(|id| resolved.scope_for_syntax(id))
                .unwrap_or(context.scope_id);
            let mut lowered_params = Vec::with_capacity(captures.len() + params.len());
            // A `[bor]` capture is a shared, read-only loan here too: a routine
            // value may observe through it but never write.
            let mut borrowed_captures = std::collections::BTreeMap::new();
            // A directly spawned anonymous routine runs exactly once, so its
            // captures thread as one-shot task arguments. In value position the
            // routine becomes a callable-many-times closure whose environment
            // is cloned per call — endpoint captures and move-only transfers
            // cannot satisfy that contract.
            let value_position = !context.direct_spawn_anonymous;
            for capture in captures {
                // The composite `[mut, bor]` mutable loan is an in-frame
                // dfr/edf capture form; a task or routine value runs outside
                // the owner's frame, where a mutable loan has no sound
                // substrate.
                if capture.mutable {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "'{}[mut, bor]' captures are only supported on dfr/edf blocks; tasks and routine values may observe with '{}[bor]' or take a value capture",
                            capture.name, capture.name
                        ),
                    ));
                }
                if value_position && capture.endpoint.is_some() {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "channel endpoint capture '{}' requires a directly spawned task; a routine value cannot own a live endpoint",
                            capture.name
                        ),
                    ));
                }
                if matches!(capture.endpoint, Some(ChannelEndpoint::Rx)) {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        "a channel receiver cannot be cloned into a spawned capture; capture c[tx] and keep c[rx] in the receiving routine",
                    ));
                }
                // Validate the capture *form* before resolving the outer binding
                // so an untagged capture reports the surface error rather than a
                // "lost its outer binding" internal error.
                if capture.endpoint.is_none() && capture.operation.is_none() {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "anonymous capture '{}' must state a channel endpoint ('{}[tx]') or a value operation ('{}[mov]')",
                            capture.name, capture.name, capture.name
                        ),
                    ));
                }
                let outer_symbol = resolved.captured_symbol(capture).ok_or_else(|| {
                    internal_error(
                        format!("capture '{}' lost its outer binding", capture.name),
                        node_origin(resolved, node),
                    )
                })?;
                reject_moved_capture(typed, resolved, node, capture, outer_symbol)?;
                if typed
                    .typed_symbol(outer_symbol)
                    .is_some_and(|symbol| symbol.is_mutex)
                {
                    return Err(capture_error(
                        resolved,
                        node,
                        capture,
                        TypecheckErrorKind::Ownership,
                        format!(
                            "mutex '{}' cannot be captured, because the body would reach its value without the lock; write a named routine with a 'mux[T]' parameter and pass it the mutex, e.g. '[>]work({})'",
                            capture.name, capture.name
                        ),
                    ));
                }
                let capture_type = typed
                    .typed_symbol(outer_symbol)
                    .and_then(|symbol| symbol.declared_type)
                    .ok_or_else(|| {
                        TypecheckError::new(
                            TypecheckErrorKind::InvalidInput,
                            format!("capture '{}' does not retain a type", capture.name),
                        )
                    })?;
                let capture_type = payloads::symbol_payload_type(typed, outer_symbol)
                    .filter(|_| capture.operation != Some(OwnershipOption::Borrow))
                    .unwrap_or(capture_type);
                let capture_symbol = decls::find_symbol_id_in_scope(
                    resolved,
                    context.source_unit_id,
                    routine_scope,
                    &[fol_resolver::SymbolKind::Capture],
                    &capture.name,
                )?;
                // A capture states either a channel endpoint (`c[tx]`, cloned as
                // a sender) or a value operation (`data[mov]`, moved whole into
                // the task environment). The two are mutually exclusive by
                // construction (the parser accepts one bracket form). An
                // untagged value capture is rejected: §2.2 requires the capture
                // boundary to state its transfer.
                let lowered_capture_type = match (capture.endpoint.as_ref(), capture.operation) {
                    (Some(ChannelEndpoint::Tx), None) => {
                        let element_type = match typed.type_table().get(capture_type) {
                            Some(CheckedType::Channel { element_type })
                            | Some(CheckedType::ChannelSender { element_type }) => *element_type,
                            _ => {
                                return Err(unsupported_node_surface(
                                    resolved,
                                    node,
                                    format!(
                                        "capture '{}[tx]' requires a chn[T] binding",
                                        capture.name
                                    ),
                                ));
                            }
                        };
                        check_task_capture(
                            typed,
                            resolved,
                            node,
                            capture,
                            element_type,
                            &format!("captured endpoint '{}[tx]'", capture.name),
                        )?;
                        let sender_type = typed
                            .type_table_mut()
                            .intern(CheckedType::ChannelSender { element_type });
                        if let Some(symbol) = typed.typed_symbol_mut(capture_symbol) {
                            symbol.is_channel_sender_capture = true;
                        }
                        sender_type
                    }
                    (None, Some(OwnershipOption::Move)) => {
                        // Owned move capture: the whole value crosses the spawn
                        // boundary, so it must be thread-safe (V3_PROC "owned
                        // captures require send").
                        if !value_position {
                            check_task_capture(
                                typed,
                                resolved,
                                node,
                                capture,
                                capture_type,
                                &format!("moved capture '{}[mov]'", capture.name),
                            )?;
                        }
                        // A closure environment re-materializes its values on
                        // every call, so a move-only value cannot be moved into
                        // a routine value that may run more than once.
                        if value_position
                            && bindings::ownership_moves_on_transfer(typed, capture_type)
                        {
                            return Err(capture_error(
                                resolved,
                                node,
                                capture,
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "moved capture '{}[mov]' cannot place a move-only value in a routine value that may run more than once; spawn the routine directly or capture with '{}[cln]' after claiming 'clone'",
                                    capture.name, capture.name
                                ),
                            ));
                        }
                        // §2.2 capture transfer boundary: `[mov]` consumes the
                        // outer binding, so later use is a use-after-move.
                        payloads::take_payload(
                            typed,
                            resolved,
                            node,
                            capture.syntax_id,
                            outer_symbol,
                        )?;
                        if let Some(origin) = node_origin(resolved, node) {
                            typed.mark_binding_moved(outer_symbol, origin);
                        }
                        capture_type
                    }
                    (None, Some(OwnershipOption::Copy)) => {
                        // Copy capture: an independent copy crosses the spawn
                        // boundary and the outer binding stays usable. The value
                        // must be a `copy` type (§4.1) and thread-safe (V3_PROC).
                        if decls::type_lacks_copy(typed, capture_type)? {
                            return Err(capture_error(
                                resolved,
                                node,
                                capture,
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "copied capture '{}[cpy]' requires a copy type; use '{}[mov]' or '{}[cln]' instead",
                                    capture.name, capture.name, capture.name
                                ),
                            ));
                        }
                        if !value_position {
                            check_task_capture(
                                typed,
                                resolved,
                                node,
                                capture,
                                capture_type,
                                &format!("copied capture '{}[cpy]'", capture.name),
                            )?;
                        }
                        // A copy leaves the source live: no `mark_binding_moved`.
                        capture_type
                    }
                    (None, Some(OwnershipOption::Clone)) => {
                        // Clone capture: an independent clone crosses the spawn
                        // boundary and the outer binding stays usable. The value
                        // must be clonable (§4.1) and thread-safe (V3_PROC). The
                        // spawn arg lowers through the same LoadLocal materialization,
                        // which renders `.clone()` only for a non-move-only value —
                        // so a move-only value (which LoadLocal would consume via
                        // `std::mem::take`) is rejected here: it needs `[mov]`.
                        if bindings::ownership_moves_on_transfer(typed, capture_type) {
                            return Err(capture_error(
                                resolved,
                                node,
                                capture,
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "cloned capture '{}[cln]' cannot clone a move-only value; use '{}[mov]' to transfer it",
                                    capture.name, capture.name
                                ),
                            ));
                        }
                        if decls::type_lacks_clone(typed, capture_type)? {
                            return Err(capture_error(
                                resolved,
                                node,
                                capture,
                                TypecheckErrorKind::Ownership,
                                format!(
                                    "cloned capture '{}[cln]' requires a clonable value",
                                    capture.name
                                ),
                            ));
                        }
                        if !value_position {
                            check_task_capture(
                                typed,
                                resolved,
                                node,
                                capture,
                                capture_type,
                                &format!("cloned capture '{}[cln]'", capture.name),
                            )?;
                        }
                        // A clone leaves the source live: no `mark_binding_moved`.
                        capture_type
                    }
                    (None, Some(OwnershipOption::Borrow)) => {
                        if value_position && !context.direct_binding_anonymous {
                            // Without an environment lifetime (§5.3) a loan
                            // may enter a routine value only when that value
                            // is a local, nonescaping binding.
                            return Err(unsupported_node_surface(
                                resolved,
                                node,
                                format!(
                                    "borrowed capture '{}[bor]' cannot escape into a routine value here; bind the routine to a local first, or use '{}[cpy]' or '{}[cln]'",
                                    capture.name, capture.name, capture.name
                                ),
                            ));
                        }
                        // §8.1: a scoped task may hold a shared loan. The task
                        // joins at scope exit, so the owner is frozen (no
                        // mutation, no transfer) until then; reads stay legal.
                        // The loan requires share-safety: the observed data
                        // must be thread-safe.
                        if bindings::ownership_moves_on_transfer(typed, capture_type) {
                            return Err(capture_error(
                                resolved,
                                node,
                                capture,
                                TypecheckErrorKind::Ownership,
                                if value_position {
                                    format!(
                                        "borrowed capture '{}[bor]' requires a clone-safe owner; pass '{}' to the routine value as a '[bor]' parameter instead",
                                        capture.name, capture.name
                                    )
                                } else {
                                    format!(
                                        "borrowed capture '{}[bor]' requires a clone-safe owner; use '{}[mov]' to transfer a move-only value into the task",
                                        capture.name, capture.name
                                    )
                                },
                            ));
                        }
                        if !value_position
                            || helpers::type_contains_shared_pointer(typed, capture_type)
                        {
                            check_task_capture(
                                typed,
                                resolved,
                                node,
                                capture,
                                capture_type,
                                &format!("borrowed capture '{}[bor]'", capture.name),
                            )?;
                        }
                        if let Some(origin) = node_origin(resolved, node) {
                            typed.register_task_borrow(
                                outer_symbol,
                                crate::model::TaskBorrow {
                                    scope: context.scope_id,
                                    origin,
                                    kind: if value_position {
                                        crate::model::TaskBorrowKind::LocalClosure
                                    } else {
                                        crate::model::TaskBorrowKind::SpawnTask
                                    },
                                },
                            );
                        }
                        capture_type
                    }
                    _ => {
                        // (None, None) is rejected above; any endpoint+operation
                        // mix is impossible (the parser accepts one bracket form).
                        return Err(internal_error(
                            format!(
                                "capture '{}' carried an unexpected endpoint/operation combination",
                                capture.name
                            ),
                            node_origin(resolved, node),
                        ));
                    }
                };
                decls::record_symbol_type(typed, capture_symbol, lowered_capture_type)?;
                if capture.operation == Some(OwnershipOption::Borrow) {
                    borrowed_captures.insert(capture_symbol, false);
                } else if capture.endpoint.is_none() {
                    if let Some(symbol) = typed.typed_symbol_mut(capture_symbol) {
                        symbol.is_mutable = true;
                    }
                }
                lowered_params.push(lowered_capture_type);
            }
            let is_procedure = matches!(node, AstNode::AnonymousPro { .. });
            let anon_sig_origin = node_origin(resolved, node);
            for param in params {
                let mut param_type =
                    decls::lower_type(typed, resolved, routine_scope, &param.param_type)?;
                if param.is_borrowable {
                    param_type = typed.type_table_mut().intern(CheckedType::Borrowed {
                        inner: param_type,
                        mutable: param.is_mutable_borrow,
                        lifetime: None,
                    });
                }
                if !is_procedure
                    && matches!(
                        typed.type_table().get(param_type),
                        Some(CheckedType::Borrowed { mutable: true, .. })
                    )
                {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::Ownership,
                        format!(
                            "parameter '{}' declares a mutable borrow '[mut, bor]' on an anonymous 'fun'; use 'pro'",
                            param.name
                        ),
                    ));
                }
                if matches!(
                    typed
                        .type_table()
                        .get(helpers::apparent_type_id(typed, param_type)?),
                    Some(CheckedType::Channel { .. })
                ) {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        anonymous_channel_message,
                    ));
                }
                helpers::reject_nested_fin_storage(
                    typed,
                    param_type,
                    anon_sig_origin.clone(),
                    &format!("parameter '{}'", param.name),
                )?;
                if let Ok(param_symbol_id) = decls::find_symbol_id_in_scope(
                    resolved,
                    context.source_unit_id,
                    routine_scope,
                    &[fol_resolver::SymbolKind::Parameter],
                    &param.name,
                ) {
                    decls::record_symbol_type(typed, param_symbol_id, param_type)?;
                }
                lowered_params.push(param_type);
            }
            let expected_return_type = match return_type.as_ref() {
                None | Some(FolType::None) => None,
                Some(ty) => Some(decls::lower_type(typed, resolved, routine_scope, ty)?),
            };
            if let Some(expected_return_type) = expected_return_type {
                helpers::reject_nested_fin_storage(
                    typed,
                    expected_return_type,
                    anon_sig_origin.clone(),
                    "return type",
                )?;
            }
            let expected_error_type = error_type
                .as_ref()
                .map(|ty| decls::lower_type(typed, resolved, routine_scope, ty))
                .transpose()?;
            if let Some(syntax_id) = syntax_id {
                typed.record_routine_exit_types(
                    *syntax_id,
                    (expected_return_type, expected_error_type),
                );
            }
            let routine_context = TypeContext {
                source_unit_id: context.source_unit_id,
                scope_id: routine_scope,
                routine_return_type: expected_return_type,
                routine_error_type: expected_error_type,
                error_call_mode: ErrorCallMode::Propagate,
                processor_task_call: None,
                allow_mutex_handle: false,
                repeating_loop_scope: None,
                inside_deferred_block: false,
                inside_error_deferred_block: false,
                field_projection_root: false,
            lends_place: false,
            reads_unlent_field: false,
                direct_spawn_anonymous: false,
                direct_binding_anonymous: false,
                discards_value: false,
            };
            type_routine_param_defaults(typed, resolved, routine_context, params)?;
            reject_immutable_capture_mutations(resolved, &borrowed_captures, body, false)?;
            let body_type = type_body(typed, resolved, routine_context, body)?;
            if !inquiries.is_empty() {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    helpers::INQUIRY_BOUNDARY,
                ));
            }
            // Anonymous routines with a declared return type require explicit 'return'
            let anon_origin = node_origin(resolved, node);
            if expected_return_type.is_some() && !body_type.is_never(typed) {
                let err = TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "anonymous routine declares a return type but not all code paths use 'return'",
                );
                return Err(match anon_origin.clone() {
                    Some(o) => err.with_fallback_origin(o),
                    None => err,
                });
            }
            // Anonymous routines with T/E must use both 'return' and 'report'
            if expected_error_type.is_some() {
                if !body_contains_return(body) && !body_runs_forever(body) {
                    let err = TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        "anonymous routine declares an error type — both 'return' and 'report' are required",
                    );
                    return Err(match anon_origin.clone() {
                        Some(o) => err.with_fallback_origin(o),
                        None => err,
                    });
                }
                if !body_contains_report(body) {
                    let err = TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        "anonymous routine declares an error type — both 'return' and 'report' are required",
                    );
                    return Err(match anon_origin {
                        Some(o) => err.with_fallback_origin(o),
                        None => err,
                    });
                }
            }
            // The expression's type is the VISIBLE signature: captures belong
            // to the routine's environment, not its call contract. The lowered
            // internal routine still threads captures as leading parameters.
            let visible_params = lowered_params[captures.len()..].to_vec();
            let routine_type_id =
                typed
                    .type_table_mut()
                    .intern(CheckedType::Routine(RoutineType {
                        generic_params: Vec::new(),
                        generic_constraints: BTreeMap::new(),
                        param_names: vec![String::new(); visible_params.len()],
                        param_defaults: vec![None; visible_params.len()],
                        variadic_index: params.iter().position(|param| param.is_variadic),
                        mutex_params: params
                            .iter()
                            .enumerate()
                            .filter_map(|(index, param)| param.is_mutex.then_some(index))
                            .collect(),
                        params: visible_params,
                        return_type: expected_return_type,
                        error_type: expected_error_type,
                        env_lifetime: false,
                        procedure: matches!(node, AstNode::AnonymousPro { .. }),
                    }));
            Ok(TypedExpr::value(routine_type_id))
        }
        AstNode::Block { syntax_id, statements } => {
            if let Some(scope_id) = syntax_id.and_then(|id| resolved.scope_for_syntax(id)) {
                type_body(typed, resolved, TypeContext { scope_id, ..context }, statements)
            } else {
                type_inline_body(typed, resolved, context, statements, false, None)
            }
        }
        AstNode::Program { declarations } => type_body(typed, resolved, context, declarations),
        AstNode::PipeOrHandler { .. } => Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::InvalidInput,
            "'on(err) { ... }' error handler is only valid on the right side of '||'",
        )),
        AstNode::When {
            expr,
            cases,
            default,
        } => controlflow::type_when(
            typed,
            resolved,
            context,
            expr,
            cases,
            default.as_deref(),
            expected_type,
        ),
        AstNode::Loop {
            syntax_id,
            condition,
            body,
            // The measure is proof-only and erased here.
            decreases: _,
            invariants: _,
        } => controlflow::type_loop(typed, resolved, context, *syntax_id, condition, body),
        AstNode::Assignment { target, value } => {
            ensure_assignable_target(
                typed,
                resolved,
                context.source_unit_id,
                context.scope_id,
                target,
            )?;
            let whole_target = whole_binding_assignment_symbol(resolved, target);
            // §8.1: a binding borrowed by a spawned scoped task is frozen —
            // the task observes it until the scope joins, so mutation is
            // rejected. Reads stay legal.
            if let Some(symbol) = assignment_root_symbol(resolved, target) {
                if let Some(task_borrow) = typed.first_task_borrow(symbol).cloned() {
                    let name = resolved
                        .symbol(symbol)
                        .map(|symbol| symbol.name.as_str())
                        .unwrap_or("<unknown>");
                    let message = format!(
                        "cannot assign to '{name}' while {} borrows it; the loan ends when the scope exits",
                        task_borrow.kind.describe()
                    );
                    return Err(node_origin(resolved, target)
                        .map_or_else(
                            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                            |origin| {
                                TypecheckError::with_origin(
                                    TypecheckErrorKind::Ownership,
                                    message.clone(),
                                    origin,
                                )
                            },
                        )
                        .with_related_origin(task_borrow.origin, "task borrow created here"));
                }
            }
            // §5.3: module-level values are immutable static values; shared
            // mutable state goes through `mux[T]`.
            if let Some(symbol) = assignment_root_symbol(resolved, target) {
                if places::is_module_level(resolved, symbol) {
                    let message = places::immutable_module_binding(resolved, symbol);
                    return Err(node_origin(resolved, target).map_or_else(
                        || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                        |origin| {
                            TypecheckError::with_origin(
                                TypecheckErrorKind::Ownership,
                                message.clone(),
                                origin,
                            )
                        },
                    ));
                }
            }
            // §5.3: a borrowed-environment closure cannot be rebound through
            // assignment either.
            if let Some(symbol) = assignment_root_symbol(resolved, value)
                .filter(|symbol| typed.is_bor_env_closure(*symbol))
            {
                let name = resolved
                    .symbol(symbol)
                    .map(|symbol| symbol.name.as_str())
                    .unwrap_or("<unknown>");
                let message = format!(
                    "closure '{name}' holds borrowed captures and cannot escape its scope; call it locally, or capture with '[cpy]' or '[cln]'"
                );
                return Err(node_origin(resolved, value).map_or_else(
                    || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                    |origin| {
                        TypecheckError::with_origin(
                            TypecheckErrorKind::Ownership,
                            message.clone(),
                            origin,
                        )
                    },
                ));
            }
            if context.inside_deferred_block {
                if let Some(symbol) =
                    whole_target.filter(|symbol| typed.moved_binding_origin(*symbol).is_some())
                {
                    let name = resolved
                        .symbol(symbol)
                        .map(|symbol| symbol.name.as_str())
                        .unwrap_or("<unknown>");
                    let message = format!(
                        "moved binding '{name}' cannot be reinitialized inside dfr/edf because delayed ownership effects are not modeled; reinitialize it before registering the deferred block"
                    );
                    return Err(node_origin(resolved, target).map_or_else(
                        || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                        |origin| {
                            TypecheckError::with_origin(
                                TypecheckErrorKind::Ownership,
                                message.clone(),
                                origin,
                            )
                        },
                    ));
                }
            }
            // §3.2: whole-binding reassignment restores a moved OR partially
            // moved mutable binding, so the target must not be typed as a
            // read here (a read of either state is rejected).
            let expected = if let Some(symbol) = whole_target.filter(|symbol| {
                typed.moved_binding_origin(*symbol).is_some()
                    || typed.first_moved_field(*symbol).is_some()
            }) {
                if let Some(borrow) = typed.active_borrow_for_owner(symbol).cloned() {
                    let name = resolved
                        .symbol(symbol)
                        .map(|symbol| symbol.name.as_str())
                        .unwrap_or("<unknown>");
                    let message = format!(
                        "cannot reinitialize moved binding '{name}' while it remains borrowed"
                    );
                    let error = node_origin(resolved, target).map_or_else(
                        || TypecheckError::new(TypecheckErrorKind::OwnerBorrowed, message.clone()),
                        |origin| {
                            TypecheckError::with_origin(
                                TypecheckErrorKind::OwnerBorrowed,
                                message.clone(),
                                origin,
                            )
                        },
                    );
                    return Err(
                        error.with_related_origin(borrow.origin, "active borrow created here")
                    );
                }
                typed
                    .typed_symbol(symbol)
                    .and_then(|symbol| symbol.declared_type)
                    .ok_or_else(|| {
                        internal_error(
                            "moved assignment target lost its checked type",
                            node_origin(resolved, target),
                        )
                    })?
            } else {
                type_assignment_place(typed, resolved, context, target)?
            };
            let actual =
                type_node_with_expectation(typed, resolved, context, value, Some(expected))?
                    .required_value("assignment value does not have a type")?;
            bindings::reject_nested_eventual_value(
                typed,
                actual,
                node_origin(resolved, value),
                "assignment",
            )?;
            ensure_assignable(typed, expected, actual, "assignment".to_string(), None)?;
            if let Some(symbol) = whole_target {
                bindings::reject_recoverable_eventual_overwrite(
                    typed,
                    resolved,
                    symbol,
                    node_origin(resolved, target),
                )?;
            }
            bindings::track_value_transfer(typed, resolved, context, Some(value), actual)?;
            if let Some((symbol, field)) = direct_field_target(resolved, target) {
                typed.mark_field_reinitialized(symbol, field, node_origin(resolved, target));
            }
            if let Some(symbol) = whole_target {
                typed.mark_binding_reinitialized(symbol, node_origin(resolved, target));
                bindings::register_recoverable_eventual_binding(
                    typed,
                    symbol,
                    actual,
                    context.scope_id,
                    node_origin(resolved, target),
                );
            }
            // Assignment is a statement. Treating it as the assigned value is
            // especially unsound for move-only values: lowering stores the
            // value into the target, so a second expression use would move the
            // same temporary twice.
            Ok(TypedExpr::none())
        }
        AstNode::FunctionCall {
            surface: CallSurface::DotIntrinsic,
            name,
            args,
            syntax_id,
            ..
        } => calls::type_dot_intrinsic_call(
            typed,
            resolved,
            context,
            name,
            args,
            *syntax_id,
            expected_type,
        ),
        AstNode::FunctionCall {
            name,
            args,
            syntax_id,
            ..
        } if name == "report" => {
            if context.inside_deferred_block {
                return Err(with_node_origin(
                    resolved,
                    node,
                    TypecheckErrorKind::InvalidInput,
                    "report is not allowed inside dfr/edf blocks; deferred cleanup cannot initiate a recoverable error exit",
                ));
            }
            calls::type_report_call(typed, resolved, context, args, *syntax_id)
        }
        AstNode::FunctionCall {
            name,
            args,
            type_args,
            syntax_id,
            ..
        } => {
            if let Ok(entry) = select_intrinsic(IntrinsicSurface::KeywordCall, name) {
                calls::type_keyword_intrinsic_call(
                    typed, resolved, context, entry, args, *syntax_id,
                )
            } else if let (Some(target), Some(call_id)) = (
                logic::relation_call_target(typed, resolved, *syntax_id),
                *syntax_id,
            ) {
                if !type_args.is_empty() {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::InvalidInput,
                        format!("relation query '{name}' takes no type arguments"),
                    ));
                }
                logic::type_query(typed, resolved, context, target, args, call_id)
            } else {
                calls::type_function_call(
                    typed, resolved, context, name, type_args, args, *syntax_id,
                )
            }
        }
        AstNode::QualifiedFunctionCall {
            path,
            type_args,
            args,
        } => match logic::relation_call(typed, resolved, node) {
            Some((target, call_id, _)) => {
                if !type_args.is_empty() {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::InvalidInput,
                        format!("relation query '{}' takes no type arguments", path.joined()),
                    ));
                }
                logic::type_query(typed, resolved, context, target, args, call_id)
            }
            None => calls::type_qualified_function_call(
                typed,
                resolved,
                context,
                path,
                type_args,
                args,
                expected_type,
            ),
        },
        AstNode::MethodCall {
            object,
            method,
            args,
            ..
        } => calls::type_method_call(typed, resolved, context, node, object, method, args),
        AstNode::FieldAccess { object, field } => {
            access::type_field_access(typed, resolved, context, object, field, expected_type)
        }
        AstNode::IndexAccess { container, index } => {
            if matches!(
                helpers::strip_comments(container),
                AstNode::ChannelAccess {
                    endpoint: ChannelEndpoint::Rx,
                    ..
                }
            ) {
                Err(unsupported_node_surface(
                    resolved,
                    node,
                    "channel receivers are blocking pull expressions and cannot be indexed; use 'var value = channel[rx]' or iterate 'for value in channel[rx]'",
                ))
            } else {
                access::type_index_access(typed, resolved, context, container, index)
            }
        }
        AstNode::SliceAccess {
            container,
            start,
            end,
            ..
        } => access::type_slice_access(
            typed,
            resolved,
            context,
            container,
            start.as_deref(),
            end.as_deref(),
        ),
        AstNode::PatternAccess {
            container,
            patterns,
        } => access::type_inner_place_access(typed, resolved, context, container, patterns),
        AstNode::Rolling { .. } => Err(unsupported_node_surface(
            resolved,
            node,
            "rolling/comprehension expressions are not yet supported",
        )),
        AstNode::Range { .. } => Err(unsupported_node_surface(
            resolved,
            node,
            "range expressions are not yet supported",
        )),
        AstNode::Select { arms, default, .. } => {
            controlflow::type_select(typed, resolved, context, node, arms, default.as_deref())
        }
        AstNode::Return { value, .. } => controlflow::type_return(
            typed,
            resolved,
            context,
            value.as_deref(),
            node_origin(resolved, node),
        ),
        AstNode::Break => {
            if let Some(loop_scope) = context.repeating_loop_scope {
                helpers::reject_recoverable_eventuals_leaving_scope(
                    typed,
                    resolved,
                    loop_scope,
                    node_origin(resolved, node),
                    "leaving the loop with break",
                )?;
                typed.record_loop_break();
            }
            Ok(TypedExpr::value(typed.builtin_types().never))
        }
        AstNode::Dfr {
            syntax_id,
            captures,
            body,
        }
        | AstNode::Edf {
            syntax_id,
            captures,
            body,
        } => {
            if body_contains_return(body) {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "return is not allowed inside dfr/edf blocks",
                ));
            }
            if body_contains_break(body) {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "break is not allowed inside dfr/edf blocks",
                ));
            }
            // Deferred blocks replay at every exit; a diverging terminator
            // inside one cannot be lowered against the surrounding exit.
            if body_contains_panic(body) {
                return Err(TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "panic is not allowed inside dfr/edf blocks",
                ));
            }
            let deferred_scope = syntax_id
                .and_then(|syntax_id| resolved.scope_for_syntax(syntax_id))
                .ok_or_else(|| {
                    internal_error("dfr/edf block lost its resolved lexical scope", None)
                })?;
            for capture in captures {
                if let Some(owner) = resolved.captured_symbol(capture) {
                    reject_moved_capture(typed, resolved, node, capture, owner)?;
                }
            }
            let _ = type_body(
                typed,
                resolved,
                TypeContext {
                    scope_id: deferred_scope,
                    inside_deferred_block: true,
                    inside_error_deferred_block: context.inside_error_deferred_block
                        || matches!(node, AstNode::Edf { .. }),
                    ..context
                },
                body,
            )?;
            let captured_modes = apply_deferred_captures(typed, resolved, node, captures)?;
            let captured_symbols = captured_modes
                .keys()
                .copied()
                .collect::<std::collections::BTreeSet<_>>();
            register_deferred_outer_binding_uses(
                typed,
                resolved,
                context.scope_id,
                &captured_symbols,
                body,
            )?;
            // §2.3: a `[bor]` capture is a shared, read-only loan; assigning
            // through it (whole or field) needs the composite `[mut, bor]`.
            reject_immutable_capture_mutations(resolved, &captured_modes, body, true)?;
            Ok(TypedExpr::none())
        }
        AstNode::Yield { .. } => Err(TypecheckError::new(
            TypecheckErrorKind::Unsupported,
            "yield expressions are not yet supported",
        )),
        AstNode::Invoke { callee, args } => {
            let callee_expr = type_node(typed, resolved, context, callee)?;
            let callee_type_id = callee_expr.value_type.ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    "invoke callee expression does not produce a value",
                )
            })?;
            let signature = match typed.type_table().get(callee_type_id) {
                Some(CheckedType::Routine(sig)) => sig.clone(),
                _ => {
                    return Err(TypecheckError::new(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "a value of the type '{}' cannot be called",
                            describe_type(typed, callee_type_id)
                        ),
                    ));
                }
            };
            if signature.procedure {
                if let Some(anchor) = crate::effect_analysis::callee_anchor(callee) {
                    typed.record_procedure_invoke(anchor);
                }
            }
            let (signature, arg_effect) = calls::check_call_arguments(
                typed,
                resolved,
                context,
                &signature,
                args,
                &invoked_name(callee),
                node_origin(resolved, node),
                false,
                false,
                false,
            )?;
            let call_effect = helpers::merge_recoverable_effects(
                typed,
                node_origin(resolved, node),
                "invoke",
                [
                    arg_effect,
                    signature
                        .error_type
                        .map(|error_type| RecoverableCallEffect { error_type }),
                ],
            )?;
            Ok(TypedExpr::maybe_value(signature.return_type).with_optional_effect(call_effect))
        }
        AstNode::TemplateCall { .. } => Err(unsupported_node_surface(
            resolved,
            node,
            "template instantiation is not yet supported",
        )),
        // A default body is typed like the body of any other routine.
        AstNode::StdDecl { body, .. } => {
            for member in body {
                if let AstNode::FunDecl { body, .. } | AstNode::ProDecl { body, .. } =
                    helpers::strip_comments(member)
                {
                    if !body.is_empty() {
                        type_node(typed, resolved, context, member)?;
                    }
                }
            }
            Ok(TypedExpr::none())
        }
        // Declaration-level constructs: type their children but produce no value.
        AstNode::DestructureDecl {
            pattern,
            type_hint,
            value,
            ..
        } => {
            // Destructuring binds each pattern name to one positional element
            // of the initializer (book 700_sugar/600_unpacking). V3 supports
            // fixed names over set/array/vector/sequence initializers; rest
            // patterns remain staged.
            let parts: Vec<&fol_parser::ast::BindingPattern> = match pattern {
                fol_parser::ast::BindingPattern::Sequence(parts) => parts.iter().collect(),
                single => vec![single],
            };
            let mut names = Vec::with_capacity(parts.len());
            for part in parts {
                match part {
                    fol_parser::ast::BindingPattern::Name(name, _) => names.push(name.clone()),
                    fol_parser::ast::BindingPattern::Rest(_) => {
                        return Err(unsupported_node_surface(
                            resolved,
                            node,
                            "rest patterns in destructuring are not yet supported; bind fixed positions instead",
                        ));
                    }
                    fol_parser::ast::BindingPattern::Sequence(_) => {
                        return Err(unsupported_node_surface(
                            resolved,
                            node,
                            "nested destructuring patterns are not yet supported",
                        ));
                    }
                }
            }
            // A literal initializer has a statically known element count, no
            // matter which container type it lands as; binding a different
            // number of names would only surface as an index fault at runtime.
            if let AstNode::ContainerLiteral { elements, .. } = value.as_ref() {
                if elements.len() != names.len() {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "destructuring binds {} names but the initializer has {} elements",
                            names.len(),
                            elements.len()
                        ),
                    ));
                }
            }
            let value_type = type_node_with_expectation(typed, resolved, context, value, None)?
                .required_value("destructuring initializer does not have a type")?;
            let apparent = helpers::apparent_type_id(typed, value_type)?;
            let element_types: Vec<CheckedTypeId> = match typed.type_table().get(apparent) {
                Some(CheckedType::Set { member_types }) => {
                    if member_types.len() != names.len() {
                        return Err(unsupported_node_surface(
                            resolved,
                            node,
                            format!(
                                "destructuring binds {} names but the initializer has {} members",
                                names.len(),
                                member_types.len()
                            ),
                        ));
                    }
                    member_types.clone()
                }
                Some(CheckedType::Array {
                    element_type: _,
                    size: Some(size),
                }) if *size != names.len() => {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "destructuring binds {} names but the array has {} elements",
                            names.len(),
                            size
                        ),
                    ));
                }
                Some(
                    CheckedType::Array { element_type, .. }
                    | CheckedType::Vector { element_type }
                    | CheckedType::Sequence { element_type },
                ) => vec![*element_type; names.len()],
                _ => {
                    return Err(unsupported_node_surface(
                        resolved,
                        node,
                        format!(
                            "destructuring requires a set, array, vector, or sequence initializer, got '{}'",
                            describe_type(typed, value_type)
                        ),
                    ));
                }
            };
            for element in &element_types {
                if bindings::ownership_moves_on_transfer(typed, *element) {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::Ownership,
                        "destructuring reads each element by value; move-only elements are not supported — extract them with an explicit removal operation",
                    ));
                }
            }
            let declared_hint = type_hint
                .as_ref()
                .map(|hint| decls::lower_type(typed, resolved, context.scope_id, hint))
                .transpose()?;
            for (name, element) in names.iter().zip(element_types.iter()) {
                let binding_type = if let Some(hint) = declared_hint {
                    helpers::ensure_assignable(
                        typed,
                        hint,
                        *element,
                        format!("destructured binding '{name}'"),
                        node_origin(resolved, node),
                    )?;
                    hint
                } else {
                    *element
                };
                let symbol = helpers::find_symbol_in_scope_chain(
                    resolved,
                    context.source_unit_id,
                    context.scope_id,
                    name,
                    fol_resolver::SymbolKind::DestructureBinding,
                )
                .ok_or_else(|| {
                    internal_error(
                        format!("destructured binding '{name}' lost its resolved symbol"),
                        node_origin(resolved, node),
                    )
                })?;
                decls::record_symbol_type(typed, symbol, binding_type)?;
            }
            Ok(TypedExpr::none())
        }
        AstNode::UseDecl { .. }
        | AstNode::TypeDecl { .. }
        | AstNode::AliasDecl { .. }
        | AstNode::DefDecl { .. }
        | AstNode::SegDecl { .. }
        | AstNode::NamedArgument { .. }
        | AstNode::Unpack { .. }
        | AstNode::Inquiry { .. } => {
            for child in node.children() {
                let _ = type_node(typed, resolved, context, child)?;
            }
            Ok(TypedExpr::none())
        }
        AstNode::Wildcard { .. } => Err(with_node_origin(
            resolved,
            node,
            TypecheckErrorKind::InvalidInput,
            "'_' marks a column only as a relation query argument or a goal argument",
        )),
        AstNode::Quantified { .. } | AstNode::Connective { .. } => Err(unsupported_node_surface(
            resolved,
            node,
            "propositions ('all', 'exi', '->', '<->') belong to theorems, ghost declarations, and logical clauses",
        )),
        AstNode::Pattern(_) => Err(unsupported_node_surface(
            resolved,
            node,
            "constructor patterns belong to ghost declarations",
        )),
    }
}

/// Check whether an AST body contains at least one `return` statement (non-recursive into nested routines).
fn body_contains_return(nodes: &[AstNode]) -> bool {
    nodes.iter().any(node_contains_return)
}

/// §2.3: inside a dfr/edf body, assignment through a captured binding is only
/// legal when the capture is the composite `[mut, bor]` mutable loan; a plain
/// `[bor]` capture is a shared, read-only loan. Nested routines and nested
/// deferred blocks carry their own capture lists, so the scan stops at them.
fn reject_immutable_capture_mutations(
    resolved: &ResolvedProgram,
    captured_modes: &std::collections::BTreeMap<SymbolId, bool>,
    body: &[AstNode],
    allows_mutable_loan: bool,
) -> Result<(), TypecheckError> {
    fn scan(
        resolved: &ResolvedProgram,
        captured_modes: &std::collections::BTreeMap<SymbolId, bool>,
        node: &AstNode,
        allows_mutable_loan: bool,
    ) -> Result<(), TypecheckError> {
        match helpers::strip_comments(node) {
            AstNode::FunDecl { .. }
            | AstNode::ProDecl { .. }
            | AstNode::AsmDecl { .. }
            | AstNode::LogDecl { .. }
            | AstNode::AnonymousFun { .. }
            | AstNode::AnonymousPro { .. }
            | AstNode::Dfr { .. }
            | AstNode::Edf { .. } => Ok(()),
            stripped => {
                // A read-only loan rules out both ways of writing through it:
                // assigning to the place, and calling a container method that
                // mutates the receiver.
                let offence = match stripped {
                    AstNode::Assignment { target, .. } => {
                        assignment_root_symbol(resolved, target).map(|symbol| (symbol, "assign"))
                    }
                    AstNode::MethodCall { object, method, .. }
                        if containers::mutating_container_method(method) =>
                    {
                        assignment_root_symbol(resolved, object).map(|symbol| (symbol, "mutate"))
                    }
                    _ => None,
                };
                if let Some((symbol, verb)) = offence {
                    if captured_modes.get(&symbol) == Some(&false) {
                        let name = resolved
                            .symbol(symbol)
                            .map(|symbol| symbol.name.clone())
                            .unwrap_or_else(|| "<binding>".to_string());
                        // Only a dfr/edf block can take the composite mutable loan, so
                        // a routine value is told what it cannot do rather than
                        // pointed at a capture form it may not use.
                        let message = if allows_mutable_loan {
                            format!(
                                "captured '{name}[bor]' is a read-only loan; capture it '{name}[mut, bor]' to {verb} through it"
                            )
                        } else {
                            format!(
                                "captured '{name}[bor]' is a read-only loan; a routine value cannot {verb} through a borrowed capture"
                            )
                        };
                        return Err(node_origin(resolved, stripped).map_or_else(
                            || TypecheckError::new(TypecheckErrorKind::Ownership, message.clone()),
                            |origin| {
                                TypecheckError::with_origin(
                                    TypecheckErrorKind::Ownership,
                                    message.clone(),
                                    origin,
                                )
                            },
                        ));
                    }
                }
                for child in stripped.children() {
                    scan(resolved, captured_modes, child, allows_mutable_loan)?;
                }
                Ok(())
            }
        }
    }
    for node in body {
        scan(resolved, captured_modes, node, allows_mutable_loan)?;
    }
    Ok(())
}

fn whole_binding_assignment_symbol(
    resolved: &ResolvedProgram,
    target: &AstNode,
) -> Option<SymbolId> {
    let (syntax_id, kind) = match helpers::strip_comments(target) {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } => (*syntax_id, ReferenceKind::Identifier),
        AstNode::QualifiedIdentifier { path } => {
            (path.syntax_id()?, ReferenceKind::QualifiedIdentifier)
        }
        _ => return None,
    };
    resolved
        .reference_at(syntax_id, kind)
        .and_then(|reference| reference.resolved)
}

/// The binding and field of a target written `binding.field`.
fn direct_field_target<'a>(
    resolved: &ResolvedProgram,
    target: &'a AstNode,
) -> Option<(SymbolId, &'a str)> {
    match helpers::strip_comments(target) {
        AstNode::FieldAccess { object, field } => {
            whole_binding_assignment_symbol(resolved, object).map(|symbol| (symbol, field.as_str()))
        }
        _ => None,
    }
}

/// Type the place an assignment writes, which may be a moved field and which
/// takes nothing out of a pointer.
fn type_assignment_place(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    target: &AstNode,
) -> Result<CheckedTypeId, TypecheckError> {
    let through_pointer = matches!(
        helpers::strip_comments(target),
        AstNode::UnaryOp {
            op: fol_parser::ast::UnaryOperator::Deref,
            ..
        }
    );
    let entry_flow = typed.ownership_flow_state();
    if let Some((symbol, field)) =
        direct_field_target(resolved, target).filter(|_| !context.inside_deferred_block)
    {
        typed.take_moved_field(symbol, field);
    } else if !through_pointer {
        // An element is stored into, never read, so a move-only one is fine.
        let writes_element = matches!(helpers::strip_comments(target), AstNode::IndexAccess { .. });
        let context = TypeContext {
            lends_place: context.lends_place || writes_element,
            ..context
        };
        return type_node(typed, resolved, context, target)?
            .required_value("assignment target does not have a type");
    }
    let place = type_node(typed, resolved, context, target);
    typed.restore_ownership_flow(&entry_flow);
    place?.required_value("assignment target does not have a type")
}

/// The root binding of an assignment target: peels field/index projections to
/// the underlying identifier, so `x`, `x.field`, and `x[i]` all resolve `x`.
fn assignment_root_symbol(resolved: &ResolvedProgram, target: &AstNode) -> Option<SymbolId> {
    let mut node = helpers::strip_comments(target);
    loop {
        match node {
            AstNode::FieldAccess { object, .. } => node = helpers::strip_comments(object),
            AstNode::IndexAccess { container, .. } => node = helpers::strip_comments(container),
            AstNode::PatternAccess { container, .. } => node = helpers::strip_comments(container),
            _ => break,
        }
    }
    whole_binding_assignment_symbol(resolved, node)
}

fn body_contains_panic(nodes: &[AstNode]) -> bool {
    nodes.iter().any(node_contains_panic)
}

fn node_contains_panic(node: &AstNode) -> bool {
    match node {
        AstNode::FunctionCall { name, .. } if name == "panic" => true,
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::AsmDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. }
        | AstNode::ThmDecl { .. } => false,
        _ => node
            .children()
            .iter()
            .any(|child| node_contains_panic(child)),
    }
}

fn anonymous_routine_type_is_lowerable(typ: &FolType) -> bool {
    match typ {
        // A loan of a lowerable type: what a C callback hands back as the
        // keeper's handle, borrowed for the invocation.
        FolType::Borrowed { inner, .. } => anonymous_routine_type_is_lowerable(inner),
        // A vector of a lowerable element: what a callback hands back as a
        // copied list.
        FolType::Vector { element_type } => anonymous_routine_type_is_lowerable(element_type),
        FolType::Int { .. }
        | FolType::Float { .. }
        | FolType::Bool
        | FolType::Char { .. }
        | FolType::Never
        | FolType::Named { .. }
        | FolType::QualifiedNamed { .. } => true,
        ty if ty.is_builtin_str() => true,
        _ => false,
    }
}

fn body_contains_break(nodes: &[AstNode]) -> bool {
    nodes.iter().any(node_contains_break)
}

/// Whether a `break` occurs at or below `node`, outside nested routines. It
/// descends through every child, so no construct can hide one.
fn node_contains_break(node: &AstNode) -> bool {
    match node {
        AstNode::Break => true,
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::AsmDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. }
        | AstNode::ThmDecl { .. } => false,
        _ => node
            .children()
            .iter()
            .any(|child| node_contains_break(child)),
    }
}

fn node_contains_return(node: &AstNode) -> bool {
    match node {
        AstNode::Return { .. } => true,
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::AsmDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. }
        | AstNode::ThmDecl { .. } => false,
        _ => node
            .children()
            .iter()
            .any(|child| node_contains_return(child)),
    }
}

/// Whether a statement of the body is a loop that never ends.
fn body_runs_forever(nodes: &[AstNode]) -> bool {
    nodes.iter().any(|node| match node {
        AstNode::Commented { node, .. } => body_runs_forever(std::slice::from_ref(node)),
        AstNode::Block { statements, .. } => body_runs_forever(statements),
        AstNode::Loop {
            condition, body, ..
        } => condition.never_ends(body),
        _ => false,
    })
}

/// Check whether an AST body contains at least one `report(...)` call (non-recursive into nested routines).
fn body_contains_report(nodes: &[AstNode]) -> bool {
    nodes.iter().any(node_contains_report)
}

fn node_contains_report(node: &AstNode) -> bool {
    match node {
        AstNode::FunctionCall { name, .. } if name == "report" => true,
        AstNode::FunDecl { .. }
        | AstNode::ProDecl { .. }
        | AstNode::AsmDecl { .. }
        | AstNode::LogDecl { .. }
        | AstNode::AnonymousFun { .. }
        | AstNode::AnonymousPro { .. }
        | AstNode::ThmDecl { .. } => false,
        _ => node
            .children()
            .iter()
            .any(|child| node_contains_report(child)),
    }
}

fn type_routine_param_defaults(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    params: &[fol_parser::ast::Parameter],
) -> Result<(), TypecheckError> {
    for param in params {
        let Some(default) = param.default.as_ref() else {
            continue;
        };
        let expected = decls::lower_type(typed, resolved, context.scope_id, &param.param_type)?;
        let typed_default =
            type_node_with_expectation(typed, resolved, context, default, Some(expected))?;
        let typed_default = plain_value_expr(
            typed,
            context,
            typed_default,
            node_origin(resolved, default),
            format!("default value for parameter '{}'", param.name),
        )?;
        let actual = typed_default.required_value(format!(
            "default value for parameter '{}' does not have a type",
            param.name
        ))?;
        ensure_assignable(
            typed,
            expected,
            actual,
            format!("default value for parameter '{}'", param.name),
            node_origin(resolved, default),
        )?;
    }
    Ok(())
}

pub(crate) fn type_body(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    nodes: &[AstNode],
) -> Result<TypedExpr, TypecheckError> {
    type_body_inner(typed, resolved, context, nodes, false, true, None)
}

pub(crate) fn type_inline_body(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    nodes: &[AstNode],
    transfer_final_value: bool,
    expected_final_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    let scope = resolved.body_scope(context.scope_id, nodes);
    let body_context = scope
        .map(|scope_id| TypeContext {
            scope_id,
            ..context
        })
        .unwrap_or(context);
    type_body_inner(
        typed,
        resolved,
        body_context,
        nodes,
        transfer_final_value,
        scope.is_some(),
        expected_final_type,
    )
}

pub(crate) fn type_body_with_expectation(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    nodes: &[AstNode],
    transfer_final_value: bool,
    owns_scope: bool,
    expected_final_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    type_body_inner(
        typed,
        resolved,
        context,
        nodes,
        transfer_final_value,
        owns_scope,
        expected_final_type,
    )
}

fn type_body_inner(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    nodes: &[AstNode],
    transfer_final_value: bool,
    owns_scope: bool,
    expected_final_type: Option<CheckedTypeId>,
) -> Result<TypedExpr, TypecheckError> {
    // Non-lexical borrow lifetimes (Slice C): a borrow ends at its last use, not
    // at the end of its lexical scope. Precompute, per borrow-eligible binding,
    // the index of the last top-level statement in this body that references it;
    // after that statement completes the loan is released so the owner is usable
    // again. Uses nested in branches/loops attribute to their enclosing
    // top-level statement, which keeps the release conservative (a statement is
    // never split), so this is sound without a full CFG.
    let mut last_use: Option<BTreeMap<SymbolId, usize>> = None;
    let mut followed = BTreeSet::new();
    let mut paused = Vec::new();
    let mut failed = false;
    let result = (|| {
        let mut final_expr = TypedExpr::none();
        let mut pending_value = None;
        let last = nodes
            .iter()
            .rposition(|node| !matches!(node, AstNode::Comment { .. }));
        for (stmt_index, node) in nodes.iter().enumerate() {
            let is_last = last == Some(stmt_index);
            paused.extend(typed.pause_ended_loans(loan_ends::statement_key(node)));
            let statement_context = TypeContext {
                discards_value: context.discards_value || !(is_last && transfer_final_value),
                ..context
            };
            let expected = expected_final_type.filter(|_| is_last);
            match type_statement(
                typed,
                resolved,
                statement_context,
                node,
                expected,
                is_last,
                &mut pending_value,
            ) {
                Ok(node_expr) => {
                    if node_expr.value_type.is_some() {
                        final_expr = node_expr;
                    }
                    if node_expr.is_never(typed) {
                        break;
                    }
                }
                Err(error) => {
                    let error = locate_error_at_node(resolved, node, error);
                    recovery::report_statement_error(typed, resolved, context, node, error);
                    pending_value = None;
                    failed = true;
                }
            }
            if owns_scope && typed.has_borrows_in_scope(context.scope_id) {
                let table = last_use.get_or_insert_with(|| {
                    if nodes.len() > 1 {
                        compute_last_statement_use(resolved, nodes)
                    } else {
                        BTreeMap::new()
                    }
                });
                typed.release_scope_borrows_dead_after(context.scope_id, stmt_index, table);
                for binding in typed.borrow_bindings_in_scope(context.scope_id) {
                    if followed.insert(binding) {
                        let rest = &nodes[stmt_index + 1..];
                        let ended =
                            loan_ends::statements_after_loan(typed, resolved, rest, binding);
                        typed.note_ended_loans(binding, ended);
                    }
                }
            }
        }
        if failed {
            return Err(TypecheckError::reported());
        }
        if final_expr.is_never(typed) {
            return Ok(final_expr);
        }
        if !transfer_final_value || context.discards_value {
            if let Some((node, expr)) = pending_value {
                reject_discarded_body_expr(typed, resolved, node, expr)?;
            }
        }
        Ok(final_expr)
    })();
    let result = match result {
        Ok(expr) if owns_scope && !expr.is_never(typed) => {
            helpers::reject_recoverable_eventuals_in_scope(typed, resolved, context.scope_id)
                .map(|()| expr)
        }
        other => other,
    };
    typed.resume_loans(paused);
    typed.forget_ended_loans(&followed);
    if owns_scope {
        typed.release_borrows_in_scope(context.scope_id);
        typed.release_mutex_guards_in_scope(context.scope_id);
        typed.release_deferred_binding_uses_in_scope(context.scope_id);
        typed.release_task_borrows_in_scope(context.scope_id);
        typed.release_recoverable_eventual_obligations_in_scope(context.scope_id);
    }
    result
}

/// The name shown for a routine value that is called.
fn invoked_name(callee: &AstNode) -> String {
    match callee {
        AstNode::Commented { node, .. } => invoked_name(node),
        AstNode::Identifier { name, .. } => name.clone(),
        AstNode::FieldAccess { field, .. } => field.clone(),
        AstNode::IndexAccess { container, .. } => {
            format!("{}[...]", invoked_name(container.as_ref()))
        }
        _ => "a routine value".to_string(),
    }
}

/// Types one statement of a body. `pending_value` is the last statement that
/// yielded a value nothing has taken yet.
fn type_statement<'a>(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &'a AstNode,
    expected: Option<CheckedTypeId>,
    is_last: bool,
    pending_value: &mut Option<(&'a AstNode, TypedExpr)>,
) -> Result<TypedExpr, TypecheckError> {
    let node_result = type_node_with_expectation(typed, resolved, context, node, expected);
    if let Some(error) = take_deferred_transfer_error(typed, resolved) {
        return Err(error);
    }
    let node_expr = node_result?;
    // A trailing read is the block's value -- that is how a `when` arm
    // yields one -- and a read of a move-only value is a deliberate
    // discarded move. Everything else that only reads is dead code.
    if !is_last {
        let moves = node_expr
            .value_type
            .is_some_and(|type_id| bindings::ownership_moves_on_transfer(typed, type_id));
        if !moves {
            reject_effectless_statement(resolved, node)?;
        }
    }
    if let Some(actual) = node_expr.value_type {
        if let Some((previous_node, previous_expr)) = pending_value.take() {
            reject_discarded_body_expr(typed, resolved, previous_node, previous_expr)?;
        }
        if node_expr.is_never(typed) {
            return Ok(node_expr);
        }
        let transfer_result =
            bindings::track_value_transfer(typed, resolved, context, Some(node), actual);
        if let Some(error) = take_deferred_transfer_error(typed, resolved) {
            return Err(error);
        }
        transfer_result?;
        *pending_value = Some((node, node_expr));
    } else if node_expr.recoverable_effect.is_some() {
        helpers::reject_recoverable_plain_use(
            node_origin(resolved, node),
            "statement-position expression",
        )?;
    }
    Ok(node_expr)
}

/// Reject a statement that cannot do anything.
///
/// A bare `5;` or `total;` is dead code, and letting it through hid worse: a
/// parenthesized assignment parses as one of these, so `(total = 99);` silently
/// did nothing and `(5 = 99);` was accepted without a word. Reads have no effect
/// -- calls, assignments, declarations and control flow do, and none of them
/// come through here.
/// Whether the expression only reads: names, literals, field projections and
/// operators over them. A call, an index, a shell operation or anything else
/// may do work, so it never counts as effectless.
fn is_pure_read(node: &AstNode) -> bool {
    match helpers::strip_comments(node) {
        AstNode::Literal(_) | AstNode::Identifier { .. } | AstNode::QualifiedIdentifier { .. } => {
            true
        }
        AstNode::FieldAccess { object, .. } => is_pure_read(object),
        // Arithmetic and logical negation only compute. Every other unary form
        // is an ownership or shell operation -- `[end]view` releases a borrow,
        // `[drf]p` may consume a pointer -- and those are the whole point of
        // the statement, so they are never effectless.
        AstNode::UnaryOp { op, operand } => {
            matches!(op, UnaryOperator::Neg | UnaryOperator::Not) && is_pure_read(operand)
        }
        AstNode::BinaryOp { op, left, right } => {
            is_pure_operator(op) && is_pure_read(left) && is_pure_read(right)
        }
        _ => false,
    }
}

/// Whether a binary operator only computes. `|`-family stages run work, and
/// `as`/`cast` are conversions the checker treats separately.
fn is_pure_operator(op: &fol_parser::ast::BinaryOperator) -> bool {
    use fol_parser::ast::BinaryOperator as Op;
    matches!(
        op,
        Op::Add
            | Op::Sub
            | Op::Mul
            | Op::Div
            | Op::Mod
            | Op::Pow
            | Op::Eq
            | Op::Ne
            | Op::Lt
            | Op::Le
            | Op::Gt
            | Op::Ge
            | Op::And
            | Op::Or
            | Op::Xor
    )
}

/// The spelling of a literal in source.
fn literal_text(literal: &fol_parser::ast::Literal) -> String {
    use fol_parser::ast::Literal;
    match literal {
        Literal::Integer(value) => value.to_string(),
        Literal::Float(value) => format!("{value:?}"),
        Literal::String(value) => format!("{value:?}"),
        Literal::Character(value) => format!("\"{}\"", value.escape_debug()),
        Literal::Boolean(value) => value.to_string(),
        Literal::Nil => "nil".to_string(),
    }
}

fn reject_effectless_statement(
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Result<(), TypecheckError> {
    // Describe what this node READS rather than what the statement "is": the
    // parser can hand back a bare name for a longer line (`a + b;` arrives as
    // just `a`), and claiming the whole statement is a name misreads the source
    // back to the author.
    let description = match node {
        AstNode::Commented { node, .. } => return reject_effectless_statement(resolved, node),
        AstNode::Literal(literal) => format!("reads the literal {}", literal_text(literal)),
        AstNode::Identifier { name, .. } => format!("reads '{name}'"),
        AstNode::QualifiedIdentifier { path } => format!("reads '{}'", path.joined()),
        AstNode::FieldAccess { field, .. } => format!("reads the field '{field}'"),
        // An arithmetic or logical statement computes a value and throws it
        // away. Only when every leaf is itself a read: `f() + 1` runs `f`, so
        // the statement is not effectless even though the sum is discarded.
        AstNode::BinaryOp { .. } | AstNode::UnaryOp { .. } if is_pure_read(node) => {
            "computes a value".to_string()
        }
        _ => return Ok(()),
    };
    let message =
        format!("this statement {description} and discards it, so it does nothing; remove it, or use its value");
    Err(match node_origin(resolved, node) {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::Unsupported, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::Unsupported, message),
    })
}

/// For each symbol referenced anywhere in `nodes`, record the highest index of
/// a top-level statement that references it. This is the last-use frontier used
/// to release non-lexical borrows (Slice C); a use nested inside a branch or
/// loop is attributed to the enclosing top-level statement.
fn compute_last_statement_use(
    resolved: &ResolvedProgram,
    nodes: &[AstNode],
) -> BTreeMap<SymbolId, usize> {
    fn collect(
        node: &AstNode,
        resolved: &ResolvedProgram,
        index: usize,
        last_use: &mut BTreeMap<SymbolId, usize>,
    ) {
        if let AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } = node
        {
            if let Some(symbol) = resolved
                .reference_at(*syntax_id, ReferenceKind::Identifier)
                .and_then(|reference| reference.resolved)
            {
                last_use.insert(symbol, index);
            }
        }
        node.for_each_child(&mut |child| collect(child, resolved, index, last_use));
    }

    let mut last_use = BTreeMap::new();
    for (index, node) in nodes.iter().enumerate() {
        collect(node, resolved, index, &mut last_use);
    }
    last_use
}

fn reject_discarded_body_expr(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
    expr: TypedExpr,
) -> Result<(), TypecheckError> {
    if expr.recoverable_effect.is_some() {
        helpers::reject_recoverable_plain_use(
            node_origin(resolved, node),
            "statement-position expression",
        )?;
    }
    // A channel send yields a must-handle `err[T]` (V3_MEM §8.2). A bare send in
    // statement position silently drops that result — and with it the unsent
    // payload on a closed receiver — so it is rejected. Bind it (`var sent:
    // err[T] = ...`), inspect it with `when ... on ... *`, or propagate it.
    if is_channel_send_node(node) {
        return Err(node_origin(resolved, node).map_or_else(
            || {
                TypecheckError::new(
                    TypecheckErrorKind::Unsupported,
                    "a channel send returns a must-handle 'err[T]'; bind it, inspect it with 'when ... on ... *', or propagate it instead of discarding the unsent payload",
                )
            },
            |origin| {
                TypecheckError::with_origin(
                    TypecheckErrorKind::Unsupported,
                    "a channel send returns a must-handle 'err[T]'; bind it, inspect it with 'when ... on ... *', or propagate it instead of discarding the unsent payload",
                    origin,
                )
            },
        ));
    }
    if let Some(actual) = expr.value_type {
        helpers::reject_discarded_recoverable_eventual(typed, actual, node_origin(resolved, node))?;
    }
    Ok(())
}

/// The binding of the enclosing routine that a capture refers to.
fn outer_capture_symbol(
    resolved: &ResolvedProgram,
    context: TypeContext,
    name: &str,
) -> Option<fol_resolver::SymbolId> {
    [
        fol_resolver::SymbolKind::ValueBinding,
        fol_resolver::SymbolKind::DestructureBinding,
        fol_resolver::SymbolKind::LoopBinder,
        fol_resolver::SymbolKind::Parameter,
        fol_resolver::SymbolKind::Capture,
    ]
    .into_iter()
    .find_map(|kind| {
        helpers::find_symbol_in_scope_chain(
            resolved,
            context.source_unit_id,
            context.scope_id,
            name,
            kind,
        )
    })
}

/// An error located at one entry of a capture list.
fn capture_error(
    resolved: &ResolvedProgram,
    routine: &AstNode,
    capture: &fol_parser::ast::RoutineCapture,
    kind: TypecheckErrorKind,
    message: impl Into<String>,
) -> TypecheckError {
    let origin = capture
        .syntax_id
        .and_then(|id| helpers::origin_for(resolved, id));
    match origin {
        Some(origin) => TypecheckError::with_origin(kind, message, origin),
        None => with_node_origin(resolved, routine, kind, message),
    }
}

/// Refuse a capture whose value may not enter a task. `subject` names the
/// capture as it is written, e.g. `moved capture 'data[mov]'`.
fn check_task_capture(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    routine: &AstNode,
    capture: &fol_parser::ast::RoutineCapture,
    type_id: CheckedTypeId,
    subject: &str,
) -> Result<(), TypecheckError> {
    let message = match helpers::crossing_blocker(typed, type_id) {
        None => return Ok(()),
        Some(helpers::CrossingBlocker::Generic) => format!(
            "{subject} hands its value to the task, so a generic owner needs a thread-safety promise; declare the parameter as '(T: send)' so every call site is checked"
        ),
        Some(blocker) => format!("{subject} cannot enter the task: {}", blocker.refusal()),
    };
    Err(capture_error(
        resolved,
        routine,
        capture,
        TypecheckErrorKind::Ownership,
        message,
    ))
}

/// A `value | channel[tx]` channel-send expression (ignoring comment wrappers).
fn is_channel_send_node(node: &AstNode) -> bool {
    matches!(
        helpers::strip_comments(node),
        AstNode::BinaryOp {
            op: fol_parser::ast::BinaryOperator::Pipe,
            right,
            ..
        } if matches!(
            helpers::strip_comments(right),
            AstNode::ChannelAccess {
                endpoint: fol_parser::ast::ChannelEndpoint::Tx,
                ..
            }
        )
    )
}

fn take_deferred_transfer_error(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
) -> Option<TypecheckError> {
    let conflict = typed.take_deferred_transfer_conflict()?;
    let name = resolved
        .symbol(conflict.symbol)
        .map(|symbol| symbol.name.as_str())
        .unwrap_or("<unknown>");
    Some(
        TypecheckError::with_origin(
            TypecheckErrorKind::Ownership,
            format!(
                "move-only binding '{name}' cannot be transferred after it is referenced by a dfr/edf body in the same lexical scope"
            ),
            conflict.transfer_origin,
        )
        .with_related_origin(conflict.deferred_origin, "deferred use registered here"),
    )
}

/// Refuses a capture of a binding that lost its value or one of its fields.
fn reject_moved_capture(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
    capture: &fol_parser::ast::RoutineCapture,
    owner: fol_resolver::SymbolId,
) -> Result<(), TypecheckError> {
    let name = &capture.name;
    let (field, origin) = if let Some(origin) = typed.moved_binding_origin(owner) {
        (None, origin)
    } else if let Some((field, origin)) = typed.first_moved_field(owner) {
        (Some(field.as_str()), origin)
    } else {
        return Ok(());
    };
    let used = node_origin(resolved, node);
    if let Some(error) = typed.repeated_move_error(owner, field, origin, used) {
        return Err(error);
    }
    let lost = field.map_or("its value".to_string(), |field| {
        format!("its field '.{field}'")
    });
    Err(capture_error(
        resolved,
        node,
        capture,
        TypecheckErrorKind::Ownership,
        format!("'{name}' cannot be captured, because {lost} was already moved"),
    )
    .with_related_origin(origin.clone(), "ownership moved here"))
}

/// Validate and apply a `dfr[...]`/`edf[...]` capture list (V3_MEM §2.3).
/// A delayed block runs in-frame at scope exit, so captures do not cross a
/// thread boundary: `bor` observes the outer binding (the deferred-use
/// registration keeps its owner restricted), `mov` transfers ownership into
/// the block's environment and invalidates the outer binding, and `cpy`/`cln`
/// duplicate under the same capability rules as spawn captures.
fn apply_deferred_captures(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
    captures: &[fol_parser::ast::RoutineCapture],
) -> Result<std::collections::BTreeMap<fol_resolver::SymbolId, bool>, TypecheckError> {
    use fol_parser::ast::OwnershipOption;

    let mut captured_symbols = std::collections::BTreeMap::new();
    for capture in captures {
        if capture.endpoint.is_some() {
            return Err(unsupported_node_surface(
                resolved,
                node,
                format!(
                    "a dfr/edf capture cannot name a channel endpoint; state a value operation such as '{}[bor]'",
                    capture.name
                ),
            ));
        }
        if capture.mutable && capture.operation != Some(OwnershipOption::Borrow) {
            return Err(unsupported_node_surface(
                resolved,
                node,
                format!(
                    "'mut' composes only with 'bor'; write '{}[mut, bor]' for a mutable loan",
                    capture.name
                ),
            ));
        }
        let Some(operation) = capture.operation else {
            return Err(unsupported_node_surface(
                resolved,
                node,
                format!(
                    "dfr/edf capture '{}' must state its operation: use '{}[bor]', '{}[mov]', '{}[cpy]', or '{}[cln]'",
                    capture.name, capture.name, capture.name, capture.name, capture.name
                ),
            ));
        };
        let outer_symbol = resolved.captured_symbol(capture).ok_or_else(|| {
            with_node_origin(
                resolved,
                node,
                TypecheckErrorKind::InvalidInput,
                format!(
                    "dfr/edf capture '{}' does not name a local binding in the enclosing scope",
                    capture.name
                ),
            )
        })?;
        // Owner assignability for a `[mut, bor]` capture is enforced by the
        // ordinary assignment rule when the body types (`var[imu]`/`con`
        // owners reject there); the capture itself only records the mode.
        captured_symbols.insert(outer_symbol, capture.mutable);
        let capture_type = typed
            .typed_symbol(outer_symbol)
            .and_then(|symbol| symbol.declared_type)
            .ok_or_else(|| {
                TypecheckError::new(
                    TypecheckErrorKind::InvalidInput,
                    format!("dfr/edf capture '{}' does not retain a type", capture.name),
                )
            })?;
        let reference = capture
            .syntax_id
            .and_then(|syntax_id| resolved.reference_at(syntax_id, ReferenceKind::Identifier))
            .and_then(|reference| typed.typed_reference_mut(reference.id));
        if let Some(reference) = reference {
            reference.resolved_type = Some(capture_type);
        }
        let capture_type =
            payloads::symbol_payload_type(typed, outer_symbol).unwrap_or(capture_type);
        match operation {
            OwnershipOption::Borrow => {}
            OwnershipOption::Move => {
                payloads::take_payload(typed, resolved, node, capture.syntax_id, outer_symbol)?;
                if let Some(origin) = node_origin(resolved, node) {
                    typed.mark_binding_moved(outer_symbol, origin);
                }
            }
            OwnershipOption::Copy => {
                if decls::type_lacks_copy(typed, capture_type)? {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::Ownership,
                        format!(
                            "copied capture '{}[cpy]' requires a copy type; use '{}[mov]' or '{}[cln]' instead",
                            capture.name, capture.name, capture.name
                        ),
                    ));
                }
            }
            OwnershipOption::Clone => {
                if bindings::ownership_moves_on_transfer(typed, capture_type) {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::Ownership,
                        format!(
                            "cloned capture '{}[cln]' cannot clone a move-only value; use '{}[mov]' to transfer it",
                            capture.name, capture.name
                        ),
                    ));
                }
                if decls::type_lacks_clone(typed, capture_type)? {
                    return Err(with_node_origin(
                        resolved,
                        node,
                        TypecheckErrorKind::Ownership,
                        format!(
                            "cloned capture '{}[cln]' requires a clonable value",
                            capture.name
                        ),
                    ));
                }
            }
            other => {
                return Err(unsupported_node_surface(
                    resolved,
                    node,
                    format!(
                        "capture operation '[{}]' is not supported on a dfr/edf capture; use bor, mov, cpy, or cln",
                        other.canonical()
                    ),
                ));
            }
        }
    }
    Ok(captured_symbols)
}

/// The scope of the routine that lexically contains `scope`, or `None` for
/// module-level scopes. Mirrors the resolver-session capture validation.
fn nearest_routine_scope(resolved: &ResolvedProgram, mut scope: ScopeId) -> Option<ScopeId> {
    loop {
        let resolved_scope = resolved.scope(scope)?;
        if resolved_scope.kind == fol_resolver::ScopeKind::Routine {
            return Some(scope);
        }
        scope = resolved_scope.parent?;
    }
}

fn register_deferred_outer_binding_uses(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    registration_scope: ScopeId,
    captured_symbols: &std::collections::BTreeSet<fol_resolver::SymbolId>,
    body: &[AstNode],
) -> Result<(), TypecheckError> {
    for node in body {
        register_deferred_outer_binding_uses_in_node(
            typed,
            resolved,
            registration_scope,
            captured_symbols,
            node,
        )?;
    }
    Ok(())
}

fn register_deferred_outer_binding_uses_in_node(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    registration_scope: ScopeId,
    captured_symbols: &std::collections::BTreeSet<fol_resolver::SymbolId>,
    node: &AstNode,
) -> Result<(), TypecheckError> {
    let stripped = helpers::strip_comments(node);
    let referenced_symbol = match stripped {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            ..
        } => {
            let reference = resolved
                .reference_at(*syntax_id, ReferenceKind::Identifier)
                .ok_or_else(|| {
                    internal_error(
                        "dfr/edf identifier use lost its resolved reference",
                        origin_for(resolved, *syntax_id),
                    )
                })?;
            let symbol = reference.resolved.ok_or_else(|| {
                internal_error(
                    "dfr/edf identifier use remained unresolved after successful typing",
                    origin_for(resolved, *syntax_id),
                )
            })?;
            Some((*syntax_id, symbol))
        }
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            ..
        } => resolved
            .reference_at(*syntax_id, ReferenceKind::FunctionCall)
            .and_then(|reference| reference.resolved)
            .map(|symbol| (*syntax_id, symbol)),
        _ => None,
    };
    if let Some((syntax_id, symbol)) = referenced_symbol {
        let declaration_scope = resolved
            .symbol(symbol)
            .map(|symbol| symbol.scope)
            .ok_or_else(|| {
                internal_error(
                    "dfr/edf identifier use lost its resolved symbol",
                    origin_for(resolved, syntax_id),
                )
            })?;
        if scope_is_same_or_ancestor(resolved, declaration_scope, registration_scope) {
            let origin = origin_for(resolved, syntax_id).ok_or_else(|| {
                internal_error("dfr/edf identifier use lost its syntax origin", None)
            })?;
            // §2.3: every routine-local outer binding a delayed block uses must
            // be declared in its capture list. Module-level values and routine
            // names are not captures.
            let is_local_binding = resolved
                .symbol(symbol)
                .map(|resolved_symbol| {
                    matches!(
                        resolved_symbol.kind,
                        fol_resolver::SymbolKind::ValueBinding
                            | fol_resolver::SymbolKind::LabelBinding
                            | fol_resolver::SymbolKind::DestructureBinding
                            | fol_resolver::SymbolKind::Parameter
                            | fol_resolver::SymbolKind::Capture
                            | fol_resolver::SymbolKind::LoopBinder
                            | fol_resolver::SymbolKind::RollingBinder
                    ) && nearest_routine_scope(resolved, resolved_symbol.scope).is_some()
                })
                .unwrap_or(false);
            // Channel bindings are not value captures: endpoint acquisition
            // inside dfr/edf is governed (and rejected) by channel analysis.
            let is_channel_binding = typed
                .typed_symbol(symbol)
                .and_then(|typed_symbol| typed_symbol.declared_type)
                .and_then(|type_id| typed.type_table().get(type_id))
                .is_some_and(|checked| {
                    matches!(
                        checked,
                        CheckedType::Channel { .. }
                            | CheckedType::ChannelSender { .. }
                            | CheckedType::ChannelReceiver { .. }
                    )
                });
            if is_local_binding && !is_channel_binding && !captured_symbols.contains(&symbol) {
                let name = resolved
                    .symbol(symbol)
                    .map(|resolved_symbol| resolved_symbol.name.clone())
                    .unwrap_or_default();
                return Err(TypecheckError::with_origin(
                    TypecheckErrorKind::Ownership,
                    format!(
                        "'{name}' is used inside this dfr/edf block but is not declared in its capture list; declare it as '{name}[bor]', '{name}[mov]', '{name}[cpy]', or '{name}[cln]'"
                    ),
                    origin,
                ));
            }
            typed.register_deferred_binding_use(
                symbol,
                crate::model::DeferredBindingUse {
                    scope: registration_scope,
                    origin,
                },
            );
        }
    }

    for child in node.children() {
        register_deferred_outer_binding_uses_in_node(
            typed,
            resolved,
            registration_scope,
            captured_symbols,
            child,
        )?;
    }
    Ok(())
}

pub(crate) fn scope_is_same_or_ancestor(
    resolved: &ResolvedProgram,
    possible_ancestor: ScopeId,
    scope: ScopeId,
) -> bool {
    std::iter::successors(Some(scope), |scope_id| {
        resolved.scope(*scope_id).and_then(|scope| scope.parent)
    })
    .any(|scope_id| scope_id == possible_ancestor)
}

#[cfg(test)]
mod tests {
    use super::helpers::{expected_nil_shell_type, unwrap_shell_result_type};
    use super::literals::type_literal_simple;
    use crate::{BuiltinType, CheckedType, TypedProgram};
    use fol_parser::ast::{AstParser, Literal};
    use fol_resolver::resolve_package;
    use fol_stream::FileStream;

    fn typed_fixture_program() -> TypedProgram {
        let fixture_path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../../test/parser/simple_var.fol"
        );
        let mut stream =
            FileStream::from_file(fixture_path).expect("Should open expression fixture");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("Expression fixture should parse");
        let resolved = resolve_package(syntax).expect("Expression fixture should resolve");
        TypedProgram::from_resolved(resolved)
    }

    #[test]
    fn literal_typing_maps_v1_scalar_literals_to_builtin_types() {
        let mut typed = typed_fixture_program();

        let int_type = type_literal_simple(&mut typed, &Literal::Integer(1), None).unwrap();
        assert_eq!(
            typed.type_table().get(int_type),
            Some(&crate::CheckedType::Builtin(BuiltinType::Int(
                fol_types::IntWidth::DEFAULT
            )))
        );
        let str_type =
            type_literal_simple(&mut typed, &Literal::String("ok".to_string()), None).unwrap();
        assert_eq!(
            typed.type_table().get(str_type),
            Some(&crate::CheckedType::Builtin(BuiltinType::Str))
        );
    }

    #[test]
    fn nil_contract_only_accepts_optional_and_error_expected_shells() {
        let mut typed = typed_fixture_program();
        let int_type = typed.builtin_types().int;
        let str_type = typed.builtin_types().str_;
        let optional_str = typed
            .type_table_mut()
            .intern(CheckedType::Optional { inner: str_type });
        let bare_error = typed
            .type_table_mut()
            .intern(CheckedType::Error { inner: None });
        let typed_error = typed.type_table_mut().intern(CheckedType::Error {
            inner: Some(str_type),
        });

        assert_eq!(expected_nil_shell_type(&typed, None).unwrap(), None);
        assert_eq!(
            expected_nil_shell_type(&typed, Some(optional_str)).unwrap(),
            Some(optional_str)
        );
        assert_eq!(
            expected_nil_shell_type(&typed, Some(bare_error)).unwrap(),
            Some(bare_error)
        );
        assert_eq!(
            expected_nil_shell_type(&typed, Some(typed_error)).unwrap(),
            Some(typed_error)
        );
        assert_eq!(
            expected_nil_shell_type(&typed, Some(int_type)).unwrap(),
            None
        );
    }

    #[test]
    fn unwrap_contract_only_accepts_optional_and_typed_error_shells() {
        let mut typed = typed_fixture_program();
        let str_type = typed.builtin_types().str_;
        let bool_type = typed.builtin_types().bool_;
        let optional_str = typed
            .type_table_mut()
            .intern(CheckedType::Optional { inner: str_type });
        let bare_error = typed
            .type_table_mut()
            .intern(CheckedType::Error { inner: None });
        let typed_error = typed.type_table_mut().intern(CheckedType::Error {
            inner: Some(bool_type),
        });

        assert_eq!(
            unwrap_shell_result_type(&typed, optional_str).unwrap(),
            Some(str_type)
        );
        assert_eq!(
            unwrap_shell_result_type(&typed, typed_error).unwrap(),
            Some(bool_type)
        );
        assert_eq!(unwrap_shell_result_type(&typed, bare_error).unwrap(), None);
        assert_eq!(
            unwrap_shell_result_type(&typed, typed.builtin_types().int).unwrap(),
            None
        );
    }
}
