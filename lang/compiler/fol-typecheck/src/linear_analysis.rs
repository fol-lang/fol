//! Linear resource flow analysis.
//!
//! A type claiming `lin` holds a resource whose release **can fail and whose
//! failure means something** -- `fclose` losing buffered writes, `close`
//! returning `EIO`, `sqlite3_close` refusing while statements are open. FOL's
//! `fin` finalization cannot carry that failure anywhere: scope-exit cleanup
//! has no caller waiting on a result. So `lin` values are not finalized at all.
//! They must be consumed exactly once, explicitly, on every path, by either an
//! ownership transfer (`[mov]`, whose release is an ordinary fallible call) or
//! `[fin]`, which states in the source that the failure is being discarded.
//!
//! The rules, each of which exists because the alternative loses information
//! silently:
//!
//! - A scope that reaches its end still holding one is a leak.
//! - `report` while holding one is refused rather than guessing whether the
//!   body's error or the release's error should win.
//! - `when` arms must agree: consumed on one path and not another means the
//!   join has no single answer.
//! - A resource acquired outside a loop cannot be consumed inside it, because
//!   the second iteration would consume it again.
//! - `dfr`/`edf` cannot consume one: those blocks run at scope exit with no
//!   caller to report a release failure to, which is the case `lin` exists to
//!   avoid.

use crate::{CheckedType, TypecheckError, TypecheckErrorKind, TypedProgram};
use fol_parser::ast::{
    AstNode, BinaryOperator, OwnershipOption, ParsedSourceUnitKind, SyntaxNodeId, SyntaxOrigin,
    UnaryOperator,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, ScopeId, SourceUnitId, SymbolId, SymbolKind};
use std::collections::{BTreeMap, BTreeSet};

/// One linear binding and where it came from.
#[derive(Clone)]
struct Slot {
    name: String,
    acquired: Option<SyntaxOrigin>,
    held: bool,
}

/// What every linear binding in scope is doing at one program point.
type State = BTreeMap<SymbolId, Slot>;

/// A routine body to analyse.
struct RoutineScope<'a> {
    name: String,
    source_unit: SourceUnitId,
    scope: ScopeId,
    body: &'a [AstNode],
    params: Vec<(SymbolId, String, Option<SyntaxOrigin>)>,
}

/// Where in the routine the walk currently is.
///
/// `loop_entry` is the set of bindings that already existed when the innermost
/// enclosing loop began; consuming one of those inside the loop is the
/// double-release the analysis is looking for.
#[derive(Clone, Default)]
struct Context {
    loop_entry: Option<BTreeSet<SymbolId>>,
    in_deferred: bool,
}

struct IndexedBinding {
    id: SymbolId,
    scope: ScopeId,
    origin: Option<SyntaxOrigin>,
    kind: SymbolKind,
}

/// Index of parameter and local binding symbols built once per program.
struct SymbolIndex {
    params_by_scope: BTreeMap<(SourceUnitId, ScopeId, String), SymbolId>,
    bindings_by_unit_name: BTreeMap<(SourceUnitId, String), Vec<IndexedBinding>>,
}

impl SymbolIndex {
    fn build(resolved: &ResolvedProgram) -> Self {
        let mut params_by_scope = BTreeMap::new();
        let mut bindings_by_unit_name: BTreeMap<(SourceUnitId, String), Vec<IndexedBinding>> =
            BTreeMap::new();
        for (id, symbol) in resolved.symbols.iter_with_ids() {
            match symbol.kind {
                SymbolKind::Parameter => {
                    params_by_scope
                        .entry((symbol.source_unit, symbol.scope, symbol.name.clone()))
                        .or_insert(id);
                }
                SymbolKind::ValueBinding
                | SymbolKind::LabelBinding
                | SymbolKind::DestructureBinding => {
                    bindings_by_unit_name
                        .entry((symbol.source_unit, symbol.name.clone()))
                        .or_default()
                        .push(IndexedBinding {
                            id,
                            scope: symbol.scope,
                            origin: symbol.origin.clone(),
                            kind: symbol.kind,
                        });
                }
                _ => {}
            }
        }
        Self {
            params_by_scope,
            bindings_by_unit_name,
        }
    }

    fn parameter_symbol(
        &self,
        source_unit: SourceUnitId,
        scope: ScopeId,
        name: &str,
    ) -> Option<SymbolId> {
        self.params_by_scope
            .get(&(source_unit, scope, name.to_string()))
            .copied()
    }

    fn binding_symbol(
        &self,
        resolved: &ResolvedProgram,
        routine: &RoutineScope,
        name: &str,
        syntax_id: Option<SyntaxNodeId>,
        destructure_only: bool,
    ) -> Option<SymbolId> {
        let origin = syntax_id.and_then(|id| resolved.syntax_index().origin(id));
        let entries = self
            .bindings_by_unit_name
            .get(&(routine.source_unit, name.to_string()))?;
        let candidates: Vec<_> = entries
            .iter()
            .filter(|entry| {
                let kind_ok = if destructure_only {
                    entry.kind == SymbolKind::DestructureBinding
                } else {
                    matches!(
                        entry.kind,
                        SymbolKind::ValueBinding | SymbolKind::LabelBinding
                    )
                };
                kind_ok && scope_descends_from(resolved, entry.scope, routine.scope)
            })
            .collect();
        if let Some(origin) = origin {
            if let Some(entry) = candidates
                .iter()
                .find(|entry| entry.origin.as_ref() == Some(origin))
            {
                return Some(entry.id);
            }
        }
        if candidates.len() == 1 {
            Some(candidates[0].id)
        } else {
            None
        }
    }
}

/// Check every routine in the program for linear-resource discipline.
pub(crate) fn validate_linear_resources(typed: &TypedProgram) -> Result<(), TypecheckError> {
    let resolved = typed.resolved();
    let syntax = resolved.syntax();
    let index = SymbolIndex::build(resolved);

    let units = syntax.source_units.iter().enumerate();
    let units = units
        .filter(|(_, unit)| unit.kind != ParsedSourceUnitKind::Build)
        .collect();
    let checked = fol_stack::map_parallel(units, |(source_index, unit)| {
        let source_unit = SourceUnitId(source_index);
        let mut routines = Vec::new();
        for item in unit
            .items
            .iter()
            .filter(|item| !item.node.is_erased_declaration())
            .filter(|item| syntax.syntax_index.left_out(item.node_id).is_none())
        {
            collect_routines(resolved, &index, source_unit, &item.node, &mut routines);
        }
        routines
            .iter()
            .try_for_each(|routine| analyze_routine(typed, resolved, &index, routine))
    });
    checked.into_iter().collect()
}

fn collect_routines<'a>(
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    source_unit: SourceUnitId,
    node: &'a AstNode,
    routines: &mut Vec<RoutineScope<'a>>,
) {
    let node = strip_comments(node);
    match node {
        AstNode::FunDecl {
            syntax_id,
            name,
            params,
            body,
            ..
        }
        | AstNode::ProDecl {
            syntax_id,
            name,
            params,
            body,
            ..
        } => {
            if let Some(scope) = syntax_id.and_then(|id| resolved.scope_for_syntax(id)) {
                let params = params
                    .iter()
                    .filter_map(|param| {
                        index
                            .parameter_symbol(source_unit, scope, &param.name)
                            .map(|symbol| (symbol, param.name.clone(), None))
                    })
                    .collect();
                routines.push(RoutineScope {
                    name: name.clone(),
                    source_unit,
                    scope,
                    body,
                    params,
                });
            }
            for child in node.children() {
                collect_routines(resolved, index, source_unit, child, routines);
            }
        }
        AstNode::AnonymousFun {
            syntax_id,
            params,
            body,
            ..
        }
        | AstNode::AnonymousPro {
            syntax_id,
            params,
            body,
            ..
        } => {
            if let Some(scope) = syntax_id.and_then(|id| resolved.scope_for_syntax(id)) {
                let params = params
                    .iter()
                    .filter_map(|param| {
                        index
                            .parameter_symbol(source_unit, scope, &param.name)
                            .map(|symbol| (symbol, param.name.clone(), None))
                    })
                    .collect();
                routines.push(RoutineScope {
                    name: "<anonymous>".to_string(),
                    source_unit,
                    scope,
                    body,
                    params,
                });
            }
            for child in node.children() {
                collect_routines(resolved, index, source_unit, child, routines);
            }
        }
        other => {
            for child in other.children() {
                collect_routines(resolved, index, source_unit, child, routines);
            }
        }
    }
}

fn analyze_routine(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
) -> Result<(), TypecheckError> {
    let mut state = State::new();
    for (symbol, name, origin) in &routine.params {
        if symbol_is_linear(typed, *symbol) {
            state.insert(
                *symbol,
                Slot {
                    name: name.clone(),
                    acquired: origin.clone().or_else(|| symbol_origin(resolved, *symbol)),
                    held: true,
                },
            );
        }
    }

    let entry: BTreeSet<SymbolId> = state.keys().copied().collect();
    let context = Context::default();
    if let Some(state) = walk_block(
        typed,
        resolved,
        index,
        routine,
        &context,
        routine.body,
        state,
        false,
        None,
    )? {
        reject_first_held(&state, &entry, |slot| {
            (
                format!(
                    "routine '{}' ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                    routine.name, slot.name, slot.name
                ),
                slot.acquired.clone(),
            )
        })?;
    }
    Ok(())
}

/// Walk a statement list, returning the fall-through state or `None` on divergence.
#[allow(clippy::too_many_arguments)]
fn walk_block(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    statements: &[AstNode],
    mut state: State,
    value_producing: bool,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<Option<State>, TypecheckError> {
    let declared_before: BTreeSet<SymbolId> = state.keys().copied().collect();
    let last_index = statements.len().saturating_sub(1);

    for (idx, statement) in statements.iter().enumerate() {
        let is_tail_value = value_producing && idx == last_index;
        let next = if is_tail_value && !is_statement_only(statement) {
            if walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                statement,
                &mut state,
                break_exits.as_deref_mut(),
            )? {
                Some(state)
            } else {
                None
            }
        } else {
            walk_statement(
                typed,
                resolved,
                index,
                routine,
                context,
                statement,
                state,
                break_exits.as_deref_mut(),
            )?
        };
        match next {
            Some(next) => state = next,
            None => return Ok(None),
        }
    }

    reject_first_held_in(&state, &declared_before, |slot| {
        (
            format!(
                "the scope ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                slot.name, slot.name
            ),
            slot.acquired.clone(),
        )
    })?;

    for symbol in state.keys().copied().collect::<Vec<_>>() {
        if !declared_before.contains(&symbol) {
            state.remove(&symbol);
        }
    }
    Ok(Some(state))
}

fn is_statement_only(node: &AstNode) -> bool {
    match strip_comments(node) {
        AstNode::VarDecl { .. }
        | AstNode::LabDecl { .. }
        | AstNode::DestructureDecl { .. }
        | AstNode::Assignment { .. }
        | AstNode::Return { .. }
        | AstNode::Break
        | AstNode::Loop { .. }
        | AstNode::Dfr { .. }
        | AstNode::Edf { .. } => true,
        AstNode::FunctionCall { name, .. } if matches!(name.as_str(), "report" | "panic") => true,
        _ => false,
    }
}

fn collect_pattern_bindings<'a>(
    pattern: &'a fol_parser::ast::BindingPattern,
    out: &mut Vec<(&'a str, Option<SyntaxNodeId>)>,
) {
    match pattern {
        fol_parser::ast::BindingPattern::Name(name, syntax_id) => {
            out.push((name.as_str(), *syntax_id));
        }
        fol_parser::ast::BindingPattern::Sequence(parts) => {
            for part in parts {
                collect_pattern_bindings(part, out);
            }
        }
        fol_parser::ast::BindingPattern::Rest(_) => {}
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_statement(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    node: &AstNode,
    mut state: State,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<Option<State>, TypecheckError> {
    let node = strip_comments(node);
    match node {
        AstNode::VarDecl {
            name,
            syntax_id,
            value,
            ..
        }
        | AstNode::LabDecl {
            name,
            syntax_id,
            value,
            ..
        } => {
            let symbol = index.binding_symbol(resolved, routine, name, *syntax_id, false);
            let lends = symbol
                .and_then(|symbol| typed.typed_symbol(symbol)?.declared_type)
                .is_some_and(|type_id| {
                    matches!(
                        typed.type_table().get(type_id),
                        Some(CheckedType::Borrowed { .. })
                    )
                });
            let walk = if lends { walk_place } else { walk_expr };
            if let Some(value) = value {
                if !walk(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    value,
                    &mut state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(None);
                }
            }
            if let Some(symbol) = symbol {
                if symbol_is_linear(typed, symbol) {
                    state.insert(
                        symbol,
                        Slot {
                            name: name.clone(),
                            acquired: syntax_id
                                .and_then(|id| resolved.syntax_index().origin(id).cloned()),
                            held: true,
                        },
                    );
                }
            }
            Ok(Some(state))
        }

        AstNode::DestructureDecl { pattern, value, .. } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                value,
                &mut state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(None);
            }
            let mut bindings = Vec::new();
            collect_pattern_bindings(pattern, &mut bindings);
            for (name, syntax_id) in bindings {
                if let Some(symbol) = index.binding_symbol(resolved, routine, name, syntax_id, true)
                {
                    if symbol_is_linear(typed, symbol) {
                        state.insert(
                            symbol,
                            Slot {
                                name: name.to_string(),
                                acquired: syntax_id
                                    .and_then(|id| resolved.syntax_index().origin(id).cloned())
                                    .or_else(|| symbol_origin(resolved, symbol)),
                                held: true,
                            },
                        );
                    }
                }
            }
            Ok(Some(state))
        }

        AstNode::Assignment { target, value } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                value,
                &mut state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(None);
            }
            if let Some(symbol) = identifier_symbol(resolved, target) {
                if let Some(slot) = state.get_mut(&symbol) {
                    if slot.held {
                        return Err(error_at(
                            format!(
                                "assigning over '{}' would drop a linear resource without releasing it",
                                slot.name
                            ),
                            slot.acquired.clone(),
                        ));
                    }
                    slot.held = true;
                }
            }
            Ok(Some(state))
        }

        AstNode::Return { value, syntax_id } => {
            if let Some(value) = value {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    value,
                    &mut state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(None);
                }
            }
            let origin = syntax_id.and_then(|id| resolved.syntax_index().origin(id).cloned());
            reject_any_held(&state, |slot| {
                (
                    format!(
                        "returning here would abandon the linear resource '{}'; release it before the return",
                        slot.name
                    ),
                    origin.clone().or_else(|| slot.acquired.clone()),
                )
            })?;
            Ok(None)
        }

        AstNode::Break => {
            let inside_loop = context.loop_entry.clone().unwrap_or_default();
            reject_first_held_in(&state, &inside_loop, |slot| {
                (
                    format!(
                        "breaking here would abandon the linear resource '{}'; release it before the break",
                        slot.name
                    ),
                    slot.acquired.clone(),
                )
            })?;
            if let Some(exits) = break_exits.as_deref_mut() {
                let outer_state: State = state
                    .into_iter()
                    .filter(|(symbol, _)| inside_loop.contains(symbol))
                    .collect();
                exits.push(outer_state);
            }
            Ok(None)
        }

        AstNode::When {
            expr,
            cases,
            default,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                expr,
                &mut state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(None);
            }
            let has_on = cases
                .iter()
                .any(|case| matches!(case, fol_parser::ast::WhenCase::On { .. }));
            if has_on {
                if let Some(symbol) = identifier_symbol(resolved, expr) {
                    if symbol_is_linear_optional(typed, symbol)
                        && state.get(&symbol).is_some_and(|slot| slot.held)
                    {
                        consume(context, &mut state, symbol)?;
                    }
                }
            }
            walk_when(
                typed,
                resolved,
                index,
                routine,
                context,
                cases,
                default,
                state,
                false,
                break_exits,
            )
        }

        AstNode::Select { arms, default, .. } => {
            for arm in arms {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    &arm.channel,
                    &mut state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(None);
                }
            }
            walk_select(
                typed,
                resolved,
                index,
                routine,
                context,
                arms,
                default,
                state,
                false,
                break_exits,
            )
        }

        AstNode::Loop {
            syntax_id,
            condition,
            body,
            ..
        } => {
            let mut binder_symbol = None;
            let mut loop_breaks = Vec::new();
            let mut body_state;
            let entry: BTreeSet<SymbolId>;
            let inner: Context;
            match condition.as_ref() {
                fol_parser::ast::LoopCondition::Condition(expr) => {
                    entry = state
                        .iter()
                        .filter(|(_, slot)| slot.held)
                        .map(|(symbol, _)| *symbol)
                        .collect();
                    inner = Context {
                        loop_entry: Some(state.keys().copied().collect()),
                        in_deferred: context.in_deferred,
                    };
                    let mut cond_state = state.clone();
                    if !walk_expr(
                        typed,
                        resolved,
                        index,
                        routine,
                        &inner,
                        expr,
                        &mut cond_state,
                        Some(&mut loop_breaks),
                    )? {
                        return agree_on_release(loop_breaks, "loop");
                    }
                    for symbol in &entry {
                        if cond_state.get(symbol).is_some_and(|slot| !slot.held) {
                            let slot = &state[symbol];
                            return Err(error_at(
                                format!(
                                    "'{}' is released inside a loop, so a second iteration would release it again; move the release after the loop",
                                    slot.name
                                ),
                                slot.acquired.clone(),
                            ));
                        }
                    }
                    body_state = cond_state;
                }
                fol_parser::ast::LoopCondition::Iteration {
                    var,
                    iterable,
                    condition: guard,
                    ..
                } => {
                    if !walk_expr(
                        typed,
                        resolved,
                        index,
                        routine,
                        context,
                        iterable,
                        &mut state,
                        break_exits.as_deref_mut(),
                    )? {
                        return Ok(None);
                    }
                    entry = state
                        .iter()
                        .filter(|(_, slot)| slot.held)
                        .map(|(symbol, _)| *symbol)
                        .collect();
                    inner = Context {
                        loop_entry: Some(state.keys().copied().collect()),
                        in_deferred: context.in_deferred,
                    };
                    binder_symbol = syntax_id
                        .and_then(|id| resolved.scope_for_syntax(id))
                        .and_then(|scope| {
                            resolved
                                .symbols_in_scope(scope)
                                .into_iter()
                                .find(|s| s.kind == SymbolKind::LoopBinder && s.name == *var)
                        })
                        .filter(|sym| symbol_is_linear(typed, sym.id))
                        .map(|sym| (sym.id, var.clone(), sym.origin.clone()));
                    body_state = state.clone();
                    if let Some((sym, name, origin)) = &binder_symbol {
                        body_state.insert(
                            *sym,
                            Slot {
                                name: name.clone(),
                                acquired: origin.clone(),
                                held: true,
                            },
                        );
                    }
                    if let Some(guard) = guard {
                        if !walk_expr(
                            typed,
                            resolved,
                            index,
                            routine,
                            &inner,
                            guard,
                            &mut body_state,
                            Some(&mut loop_breaks),
                        )? {
                            let mut exits = vec![state];
                            exits.extend(loop_breaks);
                            return agree_on_release(exits, "loop");
                        }
                        for symbol in &entry {
                            if body_state.get(symbol).is_some_and(|slot| !slot.held) {
                                let slot = &state[symbol];
                                return Err(error_at(
                                    format!(
                                        "'{}' is released inside a loop, so a second iteration would release it again; move the release after the loop",
                                        slot.name
                                    ),
                                    slot.acquired.clone(),
                                ));
                            }
                        }
                        if let Some((sym, _, _)) = &binder_symbol {
                            if let Some(slot) = body_state.get(sym) {
                                if slot.held {
                                    return Err(error_at(
                                        format!(
                                            "the loop guard can skip an iteration while still holding the linear resource '{}'; release it in the guard or check inside the loop body",
                                            slot.name
                                        ),
                                        slot.acquired.clone(),
                                    ));
                                }
                            }
                        }
                    }
                }
            }

            if let Some(mut after) = walk_block(
                typed,
                resolved,
                index,
                routine,
                &inner,
                body,
                body_state,
                false,
                Some(&mut loop_breaks),
            )? {
                if let Some((sym, _, _)) = &binder_symbol {
                    if let Some(slot) = after.remove(sym) {
                        if slot.held {
                            return Err(error_at(
                                format!(
                                    "the scope ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                                    slot.name, slot.name
                                ),
                                slot.acquired,
                            ));
                        }
                    }
                }
                for symbol in &entry {
                    if after.get(symbol).is_some_and(|slot| !slot.held) {
                        let slot = &state[symbol];
                        return Err(error_at(
                            format!(
                                "'{}' is released inside a loop, so a second iteration would release it again; move the release after the loop",
                                slot.name
                            ),
                            slot.acquired.clone(),
                        ));
                    }
                }
            }
            let mut exits = Vec::new();
            if !condition.is_always_true() {
                exits.push(state);
            }
            exits.extend(loop_breaks);
            agree_on_release(exits, "loop")
        }

        AstNode::Block { statements, .. } => walk_block(
            typed,
            resolved,
            index,
            routine,
            context,
            statements,
            state,
            false,
            break_exits,
        ),

        AstNode::Dfr { body, .. } | AstNode::Edf { body, .. } => {
            let inner = Context {
                loop_entry: context.loop_entry.clone(),
                in_deferred: true,
            };
            walk_block(
                typed,
                resolved,
                index,
                routine,
                &inner,
                body,
                state.clone(),
                false,
                None,
            )?;
            Ok(Some(state))
        }

        AstNode::FunctionCall { name, args, .. } if name == "report" => {
            for arg in args {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    arg,
                    &mut state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(None);
                }
            }
            if let Some(slot) = state.values().find(|slot| slot.held) {
                let mut error = error_at(
                    format!(
                        "cannot report while holding the linear resource '{}': the release can fail too, and only one error can be returned; release '{}' before reporting",
                        slot.name, slot.name
                    ),
                    node_origin(resolved, node).or_else(|| slot.acquired.clone()),
                );
                if let Some(acquired) = slot.acquired.clone() {
                    error = error.with_related_origin(
                        acquired,
                        format!("'{}' is acquired here and still held", slot.name),
                    );
                }
                return Err(error);
            }
            Ok(None)
        }

        AstNode::FunctionCall { name, args, .. } if name == "panic" => {
            for arg in args {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    arg,
                    &mut state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(None);
                }
            }
            Ok(None)
        }

        other => {
            if let Some(name) = discarded_linear_call(typed, resolved, other) {
                return Err(error_at(
                    format!(
                        "'{name}' returns a linear resource and its result is discarded; bind it so it can be released"
                    ),
                    node_origin(resolved, other),
                ));
            }
            if walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                other,
                &mut state,
                break_exits,
            )? {
                Ok(Some(state))
            } else {
                Ok(None)
            }
        }
    }
}

fn routine_returns_linear(typed: &TypedProgram, symbol: SymbolId) -> bool {
    let Some(type_id) = typed.typed_symbol(symbol).and_then(|s| s.declared_type) else {
        return false;
    };
    let Ok(apparent) = crate::exprs::helpers::apparent_type_id(typed, type_id) else {
        return false;
    };
    let Some(CheckedType::Routine(routine)) = typed.type_table().get(apparent) else {
        return false;
    };
    routine
        .return_type
        .is_some_and(|type_id| typed.type_resolves_to_lin(type_id))
}

fn expr_type_id(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Option<crate::CheckedTypeId> {
    let node = strip_comments(node);
    if let Some(id) = node.syntax_id() {
        if let Some(ty) = typed.typed_node(id).and_then(|n| n.inferred_type) {
            return Some(ty);
        }
    }
    match node {
        AstNode::Identifier { .. } => {
            let sym = identifier_symbol(resolved, node)?;
            typed.typed_symbol(sym).and_then(|s| s.declared_type)
        }
        AstNode::Invoke { callee, .. } => {
            let callee_ty = expr_type_id(typed, resolved, callee)?;
            let apparent = crate::exprs::helpers::apparent_type_id(typed, callee_ty).ok()?;
            match typed.type_table().get(apparent) {
                Some(CheckedType::Routine(sig)) => sig.return_type,
                _ => None,
            }
        }
        _ => None,
    }
}

fn discarded_linear_call(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &AstNode,
) -> Option<String> {
    let (syntax_id, symbol, name) = match strip_comments(node) {
        AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            name,
            ..
        } => (
            Some(*syntax_id),
            call_target(resolved, *syntax_id, ReferenceKind::FunctionCall),
            name.clone(),
        ),
        AstNode::QualifiedFunctionCall { path, .. } => {
            let id = path.final_syntax_id.or(path.syntax_id);
            (
                id,
                id.and_then(|id| call_target(resolved, id, ReferenceKind::QualifiedFunctionCall)),
                path.segments.join("::"),
            )
        }
        AstNode::MethodCall {
            syntax_id: Some(syntax_id),
            method,
            ..
        } => (
            Some(*syntax_id),
            typed.method_call_target(*syntax_id),
            method.clone(),
        ),
        AstNode::Invoke { callee, .. } => {
            let callee_ty = expr_type_id(typed, resolved, callee)?;
            let apparent = crate::exprs::helpers::apparent_type_id(typed, callee_ty).ok()?;
            let Some(CheckedType::Routine(sig)) = typed.type_table().get(apparent) else {
                return None;
            };
            let returns_lin = sig
                .return_type
                .is_some_and(|type_id| typed.type_resolves_to_lin(type_id));
            return returns_lin.then(|| "<invoke>".to_string());
        }
        _ => return None,
    };
    if let Some(id) = syntax_id {
        if typed
            .call_signature(id)
            .and_then(|sig| sig.return_type)
            .is_some_and(|type_id| typed.type_resolves_to_lin(type_id))
            || typed
                .typed_node(id)
                .and_then(|node| node.inferred_type)
                .is_some_and(|type_id| typed.type_resolves_to_lin(type_id))
        {
            return Some(name);
        }
    }
    let symbol = symbol?;
    routine_returns_linear(typed, symbol).then_some(name)
}

fn call_target(
    resolved: &ResolvedProgram,
    syntax_id: SyntaxNodeId,
    kind: ReferenceKind,
) -> Option<SymbolId> {
    resolved
        .reference_at(syntax_id, kind)
        .and_then(|reference| reference.resolved)
}

fn node_origin(resolved: &ResolvedProgram, node: &AstNode) -> Option<SyntaxOrigin> {
    node.syntax_id()
        .and_then(|id| resolved.syntax_index().origin(id).cloned())
}

#[allow(clippy::too_many_arguments)]
fn walk_when(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    cases: &[fol_parser::ast::WhenCase],
    default: &Option<Vec<AstNode>>,
    state: State,
    value_producing: bool,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<Option<State>, TypecheckError> {
    let mut survivors: Vec<State> = Vec::new();
    for case in cases {
        let mut branch_state = state.clone();
        let on_binding = match case {
            fol_parser::ast::WhenCase::On { channel, .. } => {
                on_binding_symbol(typed, resolved, channel)
            }
            _ => None,
        };
        if let Some((sym, name, origin)) = &on_binding {
            branch_state.insert(
                *sym,
                Slot {
                    name: name.clone(),
                    acquired: origin.clone(),
                    held: true,
                },
            );
        }
        if let Some(mut after) = walk_block(
            typed,
            resolved,
            index,
            routine,
            context,
            case_body(case),
            branch_state,
            value_producing,
            break_exits.as_deref_mut(),
        )? {
            if let Some((sym, _, _)) = &on_binding {
                if let Some(slot) = after.remove(sym) {
                    if slot.held {
                        return Err(error_at(
                            format!(
                                "the scope ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                                slot.name, slot.name
                            ),
                            slot.acquired,
                        ));
                    }
                }
            }
            survivors.push(after);
        }
    }
    let default_body: &[AstNode] = default.as_deref().unwrap_or(&[]);
    if let Some(after) = walk_block(
        typed,
        resolved,
        index,
        routine,
        context,
        default_body,
        state,
        value_producing,
        break_exits,
    )? {
        survivors.push(after);
    }
    agree_on_release(survivors, "when")
}

fn symbol_is_linear_optional(typed: &TypedProgram, symbol: SymbolId) -> bool {
    let Some(type_id) = typed.typed_symbol(symbol).and_then(|s| s.declared_type) else {
        return false;
    };
    matches!(
        typed.type_table().get(type_id),
        Some(CheckedType::Optional { inner }) if typed.type_resolves_to_lin(*inner)
    )
}

fn on_binding_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    channel: &AstNode,
) -> Option<(SymbolId, String, Option<SyntaxOrigin>)> {
    let AstNode::Identifier {
        name,
        syntax_id: Some(syntax_id),
    } = strip_comments(channel)
    else {
        return None;
    };
    let scope = resolved.scope_for_syntax(*syntax_id)?;
    let symbol = resolved
        .symbols_in_scope(scope)
        .into_iter()
        .find(|s| s.kind == SymbolKind::ValueBinding && s.name == *name)?;
    if !symbol_is_linear(typed, symbol.id) {
        return None;
    }
    let origin = resolved.syntax_index().origin(*syntax_id).cloned();
    Some((symbol.id, name.clone(), origin))
}

fn select_arm_binding_symbol(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    arm: &fol_parser::ast::SelectArm,
    used_scopes: &mut BTreeSet<ScopeId>,
    routine: &RoutineScope,
) -> Option<(SymbolId, String, Option<SyntaxOrigin>)> {
    let scope = arm
        .binding_syntax_id
        .and_then(|id| resolved.scope_for_syntax(id))
        .or_else(|| {
            resolved
                .scopes
                .iter_with_ids()
                .find_map(|(scope_id, scope)| {
                    (scope.source_unit == Some(routine.source_unit)
                        && !used_scopes.contains(&scope_id)
                        && scope.symbols.iter().any(|symbol_id| {
                            resolved.symbol(*symbol_id).is_some_and(|symbol| {
                                symbol.kind == SymbolKind::ValueBinding
                                    && symbol.name == arm.binding
                            })
                        }))
                    .then_some(scope_id)
                })
        })?;
    used_scopes.insert(scope);
    let symbol = resolved
        .symbols_in_scope(scope)
        .into_iter()
        .find(|s| s.kind == SymbolKind::ValueBinding && s.name == arm.binding)?;
    if !symbol_is_linear(typed, symbol.id) {
        return None;
    }
    let origin = arm
        .binding_syntax_id
        .and_then(|id| resolved.syntax_index().origin(id).cloned())
        .or_else(|| symbol.origin.clone());
    Some((symbol.id, arm.binding.clone(), origin))
}

#[allow(clippy::too_many_arguments)]
fn walk_select(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    arms: &[fol_parser::ast::SelectArm],
    default: &Option<Vec<AstNode>>,
    state: State,
    value_producing: bool,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<Option<State>, TypecheckError> {
    let mut survivors: Vec<State> = Vec::new();
    let mut used_scopes = BTreeSet::new();
    for arm in arms {
        let mut branch_state = state.clone();
        let arm_binding =
            select_arm_binding_symbol(typed, resolved, arm, &mut used_scopes, routine);
        if let Some((sym, name, origin)) = &arm_binding {
            branch_state.insert(
                *sym,
                Slot {
                    name: name.clone(),
                    acquired: origin.clone(),
                    held: true,
                },
            );
        }
        if let Some(mut after) = walk_block(
            typed,
            resolved,
            index,
            routine,
            context,
            &arm.body,
            branch_state,
            value_producing,
            break_exits.as_deref_mut(),
        )? {
            if let Some((sym, _, _)) = &arm_binding {
                if let Some(slot) = after.remove(sym) {
                    if slot.held {
                        return Err(error_at(
                            format!(
                                "the scope ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                                slot.name, slot.name
                            ),
                            slot.acquired,
                        ));
                    }
                }
            }
            survivors.push(after);
        }
    }
    if let Some(body) = default {
        if let Some(after) = walk_block(
            typed,
            resolved,
            index,
            routine,
            context,
            body,
            state,
            value_producing,
            break_exits,
        )? {
            survivors.push(after);
        }
    }
    agree_on_release(survivors, "select")
}

fn agree_on_release(
    survivors: Vec<State>,
    construct: &str,
) -> Result<Option<State>, TypecheckError> {
    let Some(first) = survivors.first().cloned() else {
        return Ok(None);
    };
    for other in survivors.iter().skip(1) {
        for (symbol, slot) in &first {
            let matching = other.get(symbol).is_some_and(|peer| peer.held == slot.held);
            if !matching {
                return Err(error_at(
                    format!(
                        "'{}' is released on some branches of this '{construct}' but not others; every path must agree on whether a linear resource has been released",
                        slot.name
                    ),
                    slot.acquired.clone(),
                ));
            }
        }
    }
    Ok(Some(first))
}

fn case_body(case: &fol_parser::ast::WhenCase) -> &[AstNode] {
    match case {
        fol_parser::ast::WhenCase::Case { body, .. }
        | fol_parser::ast::WhenCase::Is { body, .. }
        | fol_parser::ast::WhenCase::In { body, .. }
        | fol_parser::ast::WhenCase::Has { body, .. }
        | fol_parser::ast::WhenCase::Of { body, .. }
        | fol_parser::ast::WhenCase::On { body, .. } => body,
    }
}

/// Walk an expression, returning `true` if evaluation can fall through or `false` if it diverges.
#[allow(clippy::too_many_arguments)]
fn walk_expr(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    node: &AstNode,
    state: &mut State,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<bool, TypecheckError> {
    let node = strip_comments(node);

    if is_capturing_node(node) {
        reject_linear_capture(resolved, node, state)?;
        return Ok(true);
    }

    if let AstNode::OwnershipOp {
        options, operand, ..
    } = node
    {
        let consuming = options
            .iter()
            .any(|option| matches!(option, OwnershipOption::Move | OwnershipOption::Finalize));
        if consuming {
            if let Some(symbol) = place_root_symbol(resolved, operand) {
                if state.contains_key(&symbol) {
                    consume(context, state, symbol)?;
                    return Ok(true);
                }
            }
        }
        if options.iter().any(|option| {
            matches!(
                option,
                OwnershipOption::Copy | OwnershipOption::Clone | OwnershipOption::Weak
            )
        }) {
            if let Some(symbol) = place_root_symbol(resolved, operand) {
                if let Some(slot) = state.get(&symbol) {
                    return Err(error_at(
                        format!(
                            "'{}' is a linear resource and cannot be duplicated; only '[mov]' and '[fin]' consume one",
                            slot.name
                        ),
                        slot.acquired.clone(),
                    ));
                }
            }
        }
    }

    if let Some(symbol) = identifier_symbol(resolved, node) {
        if let Some(slot) = state.get(&symbol) {
            if !slot.held {
                return Err(error_at(
                    format!("'{}' has already been released", slot.name),
                    slot.acquired.clone(),
                ));
            }
        }
    }

    match node {
        AstNode::OwnershipOp { options, .. } if options.contains(&OwnershipOption::Borrow) => {
            return walk_place(
                typed,
                resolved,
                index,
                routine,
                context,
                node,
                state,
                break_exits,
            );
        }
        AstNode::FieldAccess { .. } | AstNode::IndexAccess { .. } => {
            return walk_place(
                typed,
                resolved,
                index,
                routine,
                context,
                node,
                state,
                break_exits,
            );
        }
        AstNode::MethodCall { object, args, .. } if lends_receiver(typed, node) => {
            if !walk_place(
                typed,
                resolved,
                index,
                routine,
                context,
                object,
                state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(false);
            }
            for arg in args {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    arg,
                    state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(false);
                }
            }
            return Ok(!crate::leaving::never_returns(typed, node));
        }
        AstNode::FunctionCall { name, args, .. } if name == "report" => {
            for arg in args {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    arg,
                    state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(false);
                }
            }
            reject_any_held(state, |slot| {
                (
                    format!(
                        "cannot report while holding the linear resource '{}': the release can fail too, and only one error can be returned; release '{}' before reporting",
                        slot.name, slot.name
                    ),
                    node_origin(resolved, node).or_else(|| slot.acquired.clone()),
                )
            })?;
            return Ok(false);
        }
        AstNode::FunctionCall { name, args, .. } if name == "panic" => {
            for arg in args {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    arg,
                    state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(false);
                }
            }
            return Ok(false);
        }
        AstNode::Return { value, .. } => {
            if let Some(value) = value {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    value,
                    state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(false);
                }
            }
            reject_any_held(state, |slot| {
                (
                    format!(
                        "returning here would abandon the linear resource '{}'; release it before the return",
                        slot.name
                    ),
                    node_origin(resolved, node).or_else(|| slot.acquired.clone()),
                )
            })?;
            return Ok(false);
        }
        AstNode::Break => {
            let inside_loop = context.loop_entry.clone().unwrap_or_default();
            reject_first_held_in(state, &inside_loop, |slot| {
                (
                    format!(
                        "breaking here would abandon the linear resource '{}'; release it before the break",
                        slot.name
                    ),
                    slot.acquired.clone(),
                )
            })?;
            if let Some(exits) = break_exits.as_deref_mut() {
                let outer_state: State = state
                    .iter()
                    .filter(|(symbol, _)| inside_loop.contains(symbol))
                    .map(|(symbol, slot)| (*symbol, slot.clone()))
                    .collect();
                exits.push(outer_state);
            }
            return Ok(false);
        }
        AstNode::Block { statements, .. } => {
            return match walk_block(
                typed,
                resolved,
                index,
                routine,
                context,
                statements,
                state.clone(),
                true,
                break_exits,
            )? {
                Some(after) => {
                    *state = after;
                    Ok(true)
                }
                None => Ok(false),
            };
        }
        AstNode::BinaryOp {
            op: BinaryOperator::PipeOr,
            left,
            right,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                left,
                state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(false);
            }
            if let Some(symbol) = identifier_symbol(resolved, left) {
                if state.get(&symbol).is_some_and(|slot| slot.held) {
                    consume(context, state, symbol)?;
                }
            }
            let lhs_ok = state.clone();
            let rhs_after = match strip_comments(right) {
                AstNode::PipeOrHandler {
                    syntax_id,
                    binding,
                    body,
                    ..
                } => {
                    let mut rhs_state = state.clone();
                    let handler_binding = syntax_id
                        .and_then(|id| resolved.scope_for_syntax(id))
                        .and_then(|scope| {
                            resolved
                                .symbols_in_scope(scope)
                                .into_iter()
                                .find(|s| s.kind == SymbolKind::ValueBinding && s.name == *binding)
                        })
                        .filter(|sym| symbol_is_linear(typed, sym.id))
                        .map(|sym| (sym.id, binding.clone(), sym.origin.clone()));
                    if let Some((sym, name, origin)) = &handler_binding {
                        rhs_state.insert(
                            *sym,
                            Slot {
                                name: name.clone(),
                                acquired: origin.clone(),
                                held: true,
                            },
                        );
                    }
                    let after = walk_block(
                        typed,
                        resolved,
                        index,
                        routine,
                        context,
                        body,
                        rhs_state,
                        true,
                        break_exits,
                    )?;
                    if let Some(mut after) = after {
                        if let Some((sym, _, _)) = &handler_binding {
                            if let Some(slot) = after.remove(sym) {
                                if slot.held {
                                    return Err(error_at(
                                        format!(
                                            "the scope ends while still holding the linear resource '{}'; release it with a consuming call or discard the failure with '[fin]{}'",
                                            slot.name, slot.name
                                        ),
                                        slot.acquired,
                                    ));
                                }
                            }
                        }
                        Some(after)
                    } else {
                        None
                    }
                }
                _ => walk_block(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    std::slice::from_ref(right),
                    state.clone(),
                    true,
                    break_exits,
                )?,
            };
            let mut survivors = vec![lhs_ok];
            if let Some(rhs_after) = rhs_after {
                survivors.push(rhs_after);
            }
            if let Some(joined) = agree_on_release(survivors, "||")? {
                *state = joined;
                return Ok(true);
            }
            return Ok(false);
        }
        AstNode::BinaryOp {
            op: op @ (BinaryOperator::And | BinaryOperator::Or),
            left,
            right,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                left,
                state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(false);
            }
            let lhs_short_circuit = state.clone();
            let mut rhs_state = state.clone();
            let rhs_falls_through = walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                right,
                &mut rhs_state,
                break_exits,
            )?;
            let mut survivors = vec![lhs_short_circuit];
            if rhs_falls_through {
                survivors.push(rhs_state);
            }
            let label = match op {
                BinaryOperator::And => "and",
                BinaryOperator::Or => "or",
                _ => unreachable!(),
            };
            if let Some(joined) = agree_on_release(survivors, label)? {
                *state = joined;
                return Ok(true);
            }
            return Ok(false);
        }
        AstNode::PatternAccess {
            container,
            patterns,
        } if patterns.is_empty() => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                container,
                state,
                break_exits,
            )? {
                return Ok(false);
            }
            if let Some(symbol) = identifier_symbol(resolved, container) {
                if state.get(&symbol).is_some_and(|slot| slot.held) {
                    consume(context, state, symbol)?;
                }
            }
            return Ok(true);
        }
        AstNode::UnaryOp {
            op: UnaryOperator::Unwrap,
            operand,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                operand,
                state,
                break_exits,
            )? {
                return Ok(false);
            }
            if let Some(symbol) = identifier_symbol(resolved, operand) {
                if state.get(&symbol).is_some_and(|slot| slot.held) {
                    consume(context, state, symbol)?;
                }
            }
            return Ok(true);
        }
        AstNode::When {
            expr,
            cases,
            default,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                expr,
                state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(false);
            }
            let has_on = cases
                .iter()
                .any(|case| matches!(case, fol_parser::ast::WhenCase::On { .. }));
            if has_on {
                if let Some(symbol) = identifier_symbol(resolved, expr) {
                    if symbol_is_linear_optional(typed, symbol)
                        && state.get(&symbol).is_some_and(|slot| slot.held)
                    {
                        consume(context, state, symbol)?;
                    }
                }
            }
            return match walk_when(
                typed,
                resolved,
                index,
                routine,
                context,
                cases,
                default,
                state.clone(),
                true,
                break_exits,
            )? {
                Some(joined) => {
                    *state = joined;
                    Ok(true)
                }
                None => Ok(false),
            };
        }
        AstNode::Select { arms, default, .. } => {
            for arm in arms {
                if !walk_expr(
                    typed,
                    resolved,
                    index,
                    routine,
                    context,
                    &arm.channel,
                    state,
                    break_exits.as_deref_mut(),
                )? {
                    return Ok(false);
                }
            }
            return match walk_select(
                typed,
                resolved,
                index,
                routine,
                context,
                arms,
                default,
                state.clone(),
                true,
                break_exits,
            )? {
                Some(joined) => {
                    *state = joined;
                    Ok(true)
                }
                None => Ok(false),
            };
        }
        _ => {}
    }

    for child in node.children() {
        if !walk_expr(
            typed,
            resolved,
            index,
            routine,
            context,
            child,
            state,
            break_exits.as_deref_mut(),
        )? {
            return Ok(false);
        }
    }
    Ok(!crate::leaving::never_returns(typed, node))
}

/// Walks a place that is only looked at, so the shell or pointer on the way to
/// it keeps what it holds.
#[allow(clippy::too_many_arguments)]
fn walk_place(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    index: &SymbolIndex,
    routine: &RoutineScope,
    context: &Context,
    place: &AstNode,
    state: &mut State,
    mut break_exits: Option<&mut Vec<State>>,
) -> Result<bool, TypecheckError> {
    let holder = match strip_comments(place) {
        AstNode::OwnershipOp {
            options, operand, ..
        } if options.contains(&OwnershipOption::Borrow) => operand,
        AstNode::FieldAccess { object, .. } => object,
        AstNode::PatternAccess {
            container,
            patterns,
        } if patterns.is_empty() => container,
        AstNode::IndexAccess {
            container,
            index: at,
        } => {
            if !walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                at,
                state,
                break_exits.as_deref_mut(),
            )? {
                return Ok(false);
            }
            container
        }
        value => {
            return walk_expr(
                typed,
                resolved,
                index,
                routine,
                context,
                value,
                state,
                break_exits,
            )
        }
    };
    walk_place(
        typed,
        resolved,
        index,
        routine,
        context,
        holder,
        state,
        break_exits,
    )
}

/// Whether the method that `call` reaches borrows its receiver.
fn lends_receiver(typed: &TypedProgram, call: &AstNode) -> bool {
    call.syntax_id()
        .and_then(|syntax_id| typed.method_call_target(syntax_id))
        .and_then(|target| typed.typed_symbol(target)?.receiver_type)
        .is_some_and(|receiver| {
            matches!(
                typed.type_table().get(receiver),
                Some(CheckedType::Borrowed { .. })
            )
        })
}

fn consume(context: &Context, state: &mut State, symbol: SymbolId) -> Result<(), TypecheckError> {
    let slot = state.get_mut(&symbol).expect("checked by the caller");
    if !slot.held {
        return Err(error_at(
            format!("'{}' has already been released", slot.name),
            slot.acquired.clone(),
        ));
    }
    if context.in_deferred {
        // A deferred block runs at scope exit with nobody waiting on a result,
        // which is exactly the shape `lin` exists to rule out: the release can
        // fail and the failure would have nowhere to go.
        return Err(error_at(
            format!(
                "'{}' cannot be released inside a deferred block: the block runs at scope exit, where a failed release has no caller to report to",
                slot.name
            ),
            slot.acquired.clone(),
        ));
    }
    slot.held = false;
    Ok(())
}

/// Refuse a closure, spawn, or nested routine that captures a linear resource.
fn reject_linear_capture(
    resolved: &ResolvedProgram,
    node: &AstNode,
    state: &State,
) -> Result<(), TypecheckError> {
    let mut seen = BTreeSet::new();
    collect_identifier_symbols(resolved, node, &mut seen);
    for symbol in seen {
        if let Some(slot) = state.get(&symbol) {
            return Err(error_at(
                format!(
                    "'{}' is a linear resource and cannot be captured: the release obligation would leave the scope that owes it",
                    slot.name
                ),
                slot.acquired.clone(),
            ));
        }
    }
    Ok(())
}

fn collect_identifier_symbols(
    resolved: &ResolvedProgram,
    node: &AstNode,
    found: &mut BTreeSet<SymbolId>,
) {
    if let Some(symbol) = identifier_symbol(resolved, node) {
        found.insert(symbol);
    }
    if let AstNode::AnonymousFun { captures, .. } | AstNode::AnonymousPro { captures, .. } =
        strip_comments(node)
    {
        for capture in captures {
            if let Some(symbol) = capture
                .syntax_id
                .and_then(|id| reference_symbol(resolved, id))
            {
                found.insert(symbol);
            }
        }
    }
    for child in node.children() {
        collect_identifier_symbols(resolved, child, found);
    }
}

fn is_capturing_node(node: &AstNode) -> bool {
    matches!(
        node,
        AstNode::Spawn { .. }
            | AstNode::AnonymousFun { .. }
            | AstNode::AnonymousPro { .. }
            | AstNode::FunDecl { .. }
            | AstNode::ProDecl { .. }
            | AstNode::LogDecl { .. }
            | AstNode::ThmDecl { .. }
    )
}

fn reject_any_held(
    state: &State,
    message: impl Fn(&Slot) -> (String, Option<SyntaxOrigin>),
) -> Result<(), TypecheckError> {
    for slot in state.values() {
        if slot.held {
            let (text, origin) = message(slot);
            return Err(error_at(text, origin));
        }
    }
    Ok(())
}

/// Refuse the first held binding that is **not** in `exempt`.
fn reject_first_held_in(
    state: &State,
    exempt: &BTreeSet<SymbolId>,
    message: impl Fn(&Slot) -> (String, Option<SyntaxOrigin>),
) -> Result<(), TypecheckError> {
    for (symbol, slot) in state {
        if slot.held && !exempt.contains(symbol) {
            let (text, origin) = message(slot);
            return Err(error_at(text, origin));
        }
    }
    Ok(())
}

fn reject_first_held(
    state: &State,
    _entry: &BTreeSet<SymbolId>,
    message: impl Fn(&Slot) -> (String, Option<SyntaxOrigin>),
) -> Result<(), TypecheckError> {
    reject_any_held(state, message)
}

fn error_at(message: String, origin: Option<SyntaxOrigin>) -> TypecheckError {
    match origin {
        Some(origin) => {
            TypecheckError::with_origin(TypecheckErrorKind::InvalidInput, message, origin)
        }
        None => TypecheckError::new(TypecheckErrorKind::InvalidInput, message),
    }
}

fn symbol_is_linear(typed: &TypedProgram, symbol: SymbolId) -> bool {
    let payload = typed
        .payload_view(symbol)
        .filter(|view| {
            matches!(&view.holder, crate::PayloadHolder::Place { fields, .. } if fields.is_empty())
        })
        .map(|view| view.payload);
    payload
        .or_else(|| typed.typed_symbol(symbol)?.declared_type)
        .is_some_and(|type_id| typed.type_resolves_to_lin(type_id))
}

fn symbol_origin(resolved: &ResolvedProgram, symbol: SymbolId) -> Option<SyntaxOrigin> {
    resolved
        .symbol(symbol)
        .and_then(|symbol| symbol.origin.clone())
}

/// The binding a place expression is rooted at: `handle`, `handle.field`, and
/// `handle[0]` all root at `handle`.
fn place_root_symbol(resolved: &ResolvedProgram, node: &AstNode) -> Option<SymbolId> {
    match strip_comments(node) {
        AstNode::Identifier { .. } => identifier_symbol(resolved, node),
        AstNode::FieldAccess { object, .. } => place_root_symbol(resolved, object),
        AstNode::IndexAccess { container, .. } => place_root_symbol(resolved, container),
        AstNode::MethodCall { object, .. } => place_root_symbol(resolved, object),
        AstNode::OwnershipOp { operand, .. } => place_root_symbol(resolved, operand),
        _ => None,
    }
}

fn scope_descends_from(resolved: &ResolvedProgram, mut scope: ScopeId, ancestor: ScopeId) -> bool {
    loop {
        if scope == ancestor {
            return true;
        }
        let Some(parent) = resolved.scope(scope).and_then(|scope| scope.parent) else {
            return false;
        };
        scope = parent;
    }
}

fn identifier_symbol(resolved: &ResolvedProgram, node: &AstNode) -> Option<SymbolId> {
    let AstNode::Identifier {
        syntax_id: Some(syntax_id),
        ..
    } = strip_comments(node)
    else {
        return None;
    };
    reference_symbol(resolved, *syntax_id)
}

fn reference_symbol(resolved: &ResolvedProgram, syntax_id: SyntaxNodeId) -> Option<SymbolId> {
    resolved
        .reference_at(syntax_id, ReferenceKind::Identifier)
        .and_then(|reference| reference.resolved)
}

fn strip_comments(mut node: &AstNode) -> &AstNode {
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner;
    }
    node
}

#[cfg(test)]
mod tests {
    use crate::{TypecheckError, Typechecker};

    fn check(source: &str) -> Result<(), Vec<TypecheckError>> {
        let fixture = fol_testkit::TempFixture::new("linear_analysis");
        std::fs::create_dir_all(&fixture).unwrap();
        let path = fixture.join("main.fol");
        std::fs::write(&path, source).unwrap();
        let mut stream = fol_stream::FileStream::from_file(path.to_str().unwrap()).unwrap();
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let parsed = fol_parser::ast::AstParser::new()
            .parse_package(&mut lexer)
            .unwrap();
        let resolved = fol_resolver::resolve_package(parsed).unwrap();
        Typechecker::new()
            .check_resolved_program(resolved)
            .map(|_| ())
    }

    const LIN_HEADER: &str = r#"
typ Handle()(lin, fin): rec = { id: int };
pro[] (Handle)finalize(): non = {};
fun[] make(): Handle = { return { id = 1 }; };
pro[] close(h: Handle): non = { [fin]h; };
"#;

    #[test]
    fn break_releasing_outer_lin_cannot_double_release_after_loop() {
        let header = r#"
typ Tok()(lin): rec = { id: int };
fun[] make_tok(): Tok = { return { id = 1 }; };
pro[] drop_tok(t: Tok): non = { [mov]t; };
"#;
        let double_release = format!(
            "{header}
pro[] bad(): non = {{
    var t: Tok = make_tok();
    loop (true) {{
        drop_tok([mov]t);
        break;
    }}
    drop_tok([mov]t);
}};
"
        );
        let err = check(&double_release).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("use of moved binding 't'")),
            "{err:?}"
        );

        let conditional_break = format!(
            "{header}
pro[] bad_cond(flag: bol): non = {{
    var t: Tok = make_tok();
    loop (flag) {{
        drop_tok([mov]t);
        break;
    }}
    drop_tok([mov]t);
}};
"
        );
        let err = check(&conditional_break).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("use of moved binding 't'")),
            "{err:?}"
        );
    }

    #[test]
    fn pipe_or_forks_and_joins_linear_release_state() {
        let source = format!(
            "{LIN_HEADER}
fun[] fallible(): int / str = {{ return 1; report \"e\"; }};
pro[] bad(): non = {{
    var h: Handle = make();
    var x: int = fallible() || {{ close([mov]h); 0 }};
}};
"
        );
        let err = check(&source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("released on some branches")),
            "{err:?}"
        );
    }

    #[test]
    fn anonymous_routines_enforce_linear_discipline() {
        let source = format!(
            "{LIN_HEADER}
pro[] bad(): non = {{
    var f: {{fun (): int}} = fun[] (): int = {{
        var h: Handle = make();
        return 1;
    }};
}};
"
        );
        let err = check(&source).unwrap_err();
        assert!(
            err.iter().any(|e| e.message().contains("linear resource")),
            "{err:?}"
        );
    }

    #[test]
    fn expression_position_when_enforces_local_linear_bindings() {
        let source = format!(
            "{LIN_HEADER}
fun[] bad(flag: bol): int = {{
    var x: int = when (flag) {{
        is (true) {{
            var h: Handle = make();
            1
        }}
        * {{ 2 }}
    }};
    return x;
}};
"
        );
        let err = check(&source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("still holding the linear resource")),
            "{err:?}"
        );
    }

    #[test]
    fn destructuring_linear_elements_is_rejected() {
        let source = r#"
typ Tok()(lin): rec = { id: int };
fun[] pair(): set[Tok, int] = { return { { id = 1 }, 2 }; };
fun[] bad(): int = {
    var t, n = pair();
    return n;
};
"#;
        let err = check(source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("move-only elements are not supported")),
            "{err:?}"
        );
    }

    #[test]
    fn discarded_invoke_returning_linear_is_rejected() {
        let source = format!(
            "{LIN_HEADER}
fun[] mk_fn(): {{fun (): Handle}} = {{
    return fun[] (): Handle = {{ return make(); }};
}};
pro[] bad(): non = {{
    mk_fn()();
}};
"
        );
        let err = check(&source).unwrap_err();
        assert!(
            err.iter().any(|e| e
                .message()
                .contains("returns a linear resource and its result is discarded")),
            "{err:?}"
        );
    }

    #[test]
    fn at_05_short_circuit_and_or_reject_conditional_linear_release() {
        let and_source = format!(
            "{LIN_HEADER}
pro[] consume_bool(h: Handle): bol = {{
    close([mov]h);
    return true;
}};
pro[] bad_and(flag: bol): bol = {{
    var h: Handle = make();
    return flag and consume_bool([mov]h);
}};
"
        );
        let err = check(&and_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("released on some branches")),
            "{err:?}"
        );

        let or_source = format!(
            "{LIN_HEADER}
pro[] consume_bool(h: Handle): bol = {{
    close([mov]h);
    return false;
}};
pro[] bad_or(flag: bol): bol = {{
    var h: Handle = make();
    return flag or consume_bool([mov]h);
}};
"
        );
        let err = check(&or_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("released on some branches")),
            "{err:?}"
        );
    }

    #[test]
    fn at_05_loop_condition_and_guard_reject_outer_linear_release() {
        let tok_header = r#"
typ Tok()(lin): rec = { id: int };
fun[] make_tok(): Tok = { return { id = 1 }; };
pro[] consume_bool(t: Tok): bol = {
    [mov]t;
    return false;
};
"#;
        let cond_source = format!(
            "{tok_header}
pro[] bad_cond(): non = {{
    var t: Tok = make_tok();
    loop (consume_bool([mov]t)) {{
    }}
}};
"
        );
        let err = check(&cond_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("'t' is moved in a loop")),
            "{err:?}"
        );

        let guard_source = format!(
            "{tok_header}
pro[] bad_guard(xs: vec[int]): non = {{
    var t: Tok = make_tok();
    loop (x in xs when consume_bool([mov]t)) {{
    }}
}};
"
        );
        let err = check(&guard_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("'t' is moved in a loop")),
            "{err:?}"
        );
    }

    #[test]
    fn at_05_iteration_loop_tracks_linear_binder() {
        let bad_source = format!(
            "{LIN_HEADER}
pro[] bad_iter(ch: chn[Handle]): non = {{
    loop (h in ch[rx]) {{
        var id: int = h.id;
    }}
}};
"
        );
        let err = check(&bad_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("still holding the linear resource")),
            "{err:?}"
        );

        let ok_source = format!(
            "{LIN_HEADER}
pro[] ok_iter(ch: chn[Handle]): non = {{
    loop (h in ch[rx]) {{
        close([mov]h);
    }}
}};
"
        );
        assert!(check(&ok_source).is_ok(), "{:?}", check(&ok_source));
    }

    #[test]
    fn at_05_select_arm_tracks_linear_binding() {
        let bad_source = format!(
            "{LIN_HEADER}
pro[] bad_select(ch: chn[Handle]): non = {{
    select {{
        when ch[rx] as h {{
            var id: int = h.id;
        }}
    }}
}};
"
        );
        let err = check(&bad_source).unwrap_err();
        assert!(
            err.iter()
                .any(|e| e.message().contains("still holding the linear resource")),
            "{err:?}"
        );

        let ok_source = format!(
            "{LIN_HEADER}
pro[] ok_select(ch: chn[Handle]): non = {{
    select {{
        when ch[rx] as h {{
            close([mov]h);
        }}
    }}
}};
"
        );
        assert!(check(&ok_source).is_ok(), "{:?}", check(&ok_source));
    }
}
