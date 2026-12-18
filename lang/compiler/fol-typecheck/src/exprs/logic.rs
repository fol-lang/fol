//! Typing for logicals: `log` clause formulas, relation goals, and relation
//! queries from ordinary code.
//!
//! A clause is a formula over goals, comparisons, and `exi` binders. This
//! module checks its shape and types; `crate::logic_analysis` lowers the
//! checked clauses into the rule IR afterwards.

use fol_parser::ast::{
    AstNode, BinaryOperator, CallSurface, Connective, Parameter, Quantifier, SyntaxNodeId,
    SyntaxOrigin, UnaryOperator,
};
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId, SymbolKind};

use super::helpers::{
    apparent_type_id, describe_type, ensure_assignable, node_origin, origin_for, plain_value_expr,
    strip_comments,
};
use super::{type_node_with_expectation, TypeContext, TypedExpr};
use crate::logic::{LogParam, LogicTarget, QueryArg, TypedLogicQuery};
use crate::{CheckedType, CheckedTypeId, TypecheckError, TypecheckErrorKind, TypedProgram};

/// The parameter shape a query or goal is checked against.
struct RelationShape {
    display: String,
    params: Vec<ShapeParam>,
}

#[derive(Clone, Copy)]
enum ShapeParam {
    Relation(CheckedTypeId),
    Column(CheckedTypeId),
}

impl RelationShape {
    fn columns(&self) -> usize {
        self.params
            .iter()
            .filter(|param| matches!(param, ShapeParam::Column(_)))
            .count()
    }

    fn relations(&self) -> usize {
        self.params.len() - self.columns()
    }
}

pub(crate) fn located(
    kind: TypecheckErrorKind,
    message: impl Into<String>,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    match origin {
        Some(origin) => TypecheckError::with_origin(kind, message, origin),
        None => TypecheckError::new(kind, message),
    }
}

/// The relation a plain call names, when it names one: a `log`, or a binding
/// or parameter of `rel[...]` type.
pub(crate) fn relation_call_target(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    syntax_id: Option<SyntaxNodeId>,
) -> Option<LogicTarget> {
    relation_reference_target(typed, resolved, syntax_id?, ReferenceKind::FunctionCall)
}

/// The relation a plain or qualified call names, with the call's syntax id
/// and arguments.
pub(crate) fn relation_call<'n>(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    node: &'n AstNode,
) -> Option<(LogicTarget, SyntaxNodeId, &'n [AstNode])> {
    let (syntax_id, kind, args) = match strip_comments(node) {
        AstNode::FunctionCall {
            surface: CallSurface::Plain,
            syntax_id: Some(syntax_id),
            args,
            ..
        } => (*syntax_id, ReferenceKind::FunctionCall, args.as_slice()),
        AstNode::QualifiedFunctionCall { path, args, .. } => (
            path.syntax_id()?,
            ReferenceKind::QualifiedFunctionCall,
            args.as_slice(),
        ),
        _ => return None,
    };
    relation_reference_target(typed, resolved, syntax_id, kind)
        .map(|target| (target, syntax_id, args))
}

/// Where a call starts: the path of a qualified call, else the node.
pub(crate) fn call_origin(resolved: &ResolvedProgram, node: &AstNode) -> Option<SyntaxOrigin> {
    match strip_comments(node) {
        AstNode::QualifiedFunctionCall { path, .. } => path
            .syntax_id()
            .and_then(|id| origin_for(resolved, id))
            .or_else(|| node_origin(resolved, node)),
        other => node_origin(resolved, other),
    }
}

fn relation_reference_target(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    syntax_id: SyntaxNodeId,
    kind: ReferenceKind,
) -> Option<LogicTarget> {
    let symbol = resolved.reference_at(syntax_id, kind)?.resolved?;
    if typed.log_signature(symbol).is_some() {
        return Some(LogicTarget::Rules(symbol));
    }
    let kind = resolved.symbol(symbol)?.kind;
    if !matches!(kind, SymbolKind::ValueBinding | SymbolKind::Parameter) {
        return None;
    }
    let declared = typed.typed_symbol(symbol)?.declared_type?;
    let apparent = apparent_type_id(typed, declared).ok()?;
    matches!(
        typed.type_table().get(apparent),
        Some(CheckedType::Relation { .. })
    )
    .then_some(LogicTarget::Value(symbol))
}

fn relation_shape(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    target: LogicTarget,
) -> Result<RelationShape, TypecheckError> {
    match target {
        LogicTarget::Rules(symbol) => {
            let signature = typed.log_signature(symbol).ok_or_else(|| {
                located(
                    TypecheckErrorKind::Internal,
                    "logical lost its signature",
                    None,
                )
            })?;
            Ok(RelationShape {
                display: signature.name.clone(),
                params: signature
                    .params
                    .iter()
                    .map(|param| match param {
                        LogParam::Relation { type_id, .. } => ShapeParam::Relation(*type_id),
                        LogParam::Column { type_id, .. } => ShapeParam::Column(*type_id),
                    })
                    .collect(),
            })
        }
        LogicTarget::Value(symbol) => {
            let columns = relation_columns_of_symbol(typed, symbol).ok_or_else(|| {
                located(
                    TypecheckErrorKind::Internal,
                    "relation binding lost its type",
                    None,
                )
            })?;
            Ok(RelationShape {
                display: resolved
                    .symbol(symbol)
                    .map(|symbol| symbol.name.clone())
                    .unwrap_or_default(),
                params: columns.into_iter().map(ShapeParam::Column).collect(),
            })
        }
    }
}

pub(crate) fn relation_columns(
    typed: &TypedProgram,
    type_id: CheckedTypeId,
) -> Option<Vec<CheckedTypeId>> {
    let apparent = apparent_type_id(typed, type_id).ok()?;
    match typed.type_table().get(apparent) {
        Some(CheckedType::Relation { columns }) => Some(columns.clone()),
        _ => None,
    }
}

fn relation_columns_of_symbol(
    typed: &TypedProgram,
    symbol: SymbolId,
) -> Option<Vec<CheckedTypeId>> {
    relation_columns(typed, typed.typed_symbol(symbol)?.declared_type?)
}

fn arity_error(
    shape: &RelationShape,
    found: usize,
    usage: &str,
    origin: Option<SyntaxOrigin>,
) -> TypecheckError {
    let plural =
        |count: usize, word: &str| format!("{count} {word}{}", if count == 1 { "" } else { "s" });
    let wanted = if shape.relations() == 0 {
        plural(shape.columns(), "column")
    } else {
        format!(
            "{} and {}",
            plural(shape.relations(), "relation argument"),
            plural(shape.columns(), "column")
        )
    };
    located(
        TypecheckErrorKind::LogicArity,
        format!(
            "{usage} on '{}' passes {}, and '{}' takes {wanted}",
            shape.display,
            plural(found, "argument"),
            shape.display
        ),
        origin,
    )
}

fn is_wildcard(node: &AstNode) -> bool {
    matches!(strip_comments(node), AstNode::Wildcard { .. })
}

/// Types one argument against a value type and returns it.
fn type_value_argument(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    arg: &AstNode,
    expected: CheckedTypeId,
    usage: &str,
) -> Result<(), TypecheckError> {
    let origin = node_origin(resolved, arg);
    let raw = type_node_with_expectation(typed, resolved, context, arg, Some(expected))?;
    let actual = plain_value_expr(typed, context, raw, origin.clone(), usage.to_string())?
        .required_value(format!("{usage} does not have a type"))?;
    ensure_assignable(
        typed,
        expected,
        apparent_type_id(typed, actual)?,
        usage.to_string(),
        origin,
    )
}

/// The type of a clause operand: its own, or `T` when it calls a `fun`
/// returning `opt[T]`, whose `nil` makes the comparison false.
fn clause_operand_type(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    arg: &AstNode,
    expected: Option<CheckedTypeId>,
    usage: &str,
) -> Result<CheckedTypeId, TypecheckError> {
    let origin = node_origin(resolved, arg);
    let raw = type_node_with_expectation(typed, resolved, context, arg, expected)?;
    let actual = plain_value_expr(typed, context, raw, origin, usage.to_string())?
        .required_value(format!("{usage} does not have a type"))?;
    let actual = apparent_type_id(typed, actual)?;
    let calls_fun = matches!(
        strip_comments(arg),
        AstNode::FunctionCall {
            surface: CallSurface::Plain,
            ..
        }
    ) && relation_call(typed, resolved, arg).is_none();
    match typed.type_table().get(actual) {
        Some(CheckedType::Optional { inner }) if calls_fun => apparent_type_id(typed, *inner),
        _ => Ok(actual),
    }
}

/// Types a clause operand against a value type.
fn type_clause_value(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    arg: &AstNode,
    expected: CheckedTypeId,
    usage: &str,
) -> Result<(), TypecheckError> {
    let actual = clause_operand_type(typed, resolved, context, arg, Some(expected), usage)?;
    ensure_assignable(
        typed,
        expected,
        actual,
        usage.to_string(),
        node_origin(resolved, arg),
    )
}

/// A query from ordinary code: `r(args)` with `_` marking output columns.
pub(crate) fn type_query(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    target: LogicTarget,
    args: &[AstNode],
    syntax_id: SyntaxNodeId,
) -> Result<TypedExpr, TypecheckError> {
    let shape = relation_shape(typed, resolved, target)?;
    let origin = origin_for(resolved, syntax_id);
    if args.len() != shape.params.len() {
        return Err(arity_error(&shape, args.len(), "query", origin));
    }
    let mut roles = Vec::with_capacity(args.len());
    let mut free = Vec::new();
    for (param, arg) in shape.params.iter().zip(args) {
        match *param {
            ShapeParam::Relation(expected) => {
                if is_wildcard(arg) {
                    return Err(located(
                        TypecheckErrorKind::InvalidInput,
                        format!(
                            "'_' stands for a column; a relation parameter of '{}' needs a relation",
                            shape.display
                        ),
                        node_origin(resolved, arg).or_else(|| origin.clone()),
                    ));
                }
                type_value_argument(
                    typed,
                    resolved,
                    context,
                    arg,
                    expected,
                    &format!("relation argument of '{}'", shape.display),
                )?;
                roles.push(QueryArg::Relation);
            }
            ShapeParam::Column(expected) => {
                if is_wildcard(arg) {
                    free.push(expected);
                    roles.push(QueryArg::Free);
                    continue;
                }
                type_value_argument(
                    typed,
                    resolved,
                    context,
                    arg,
                    expected,
                    &format!("query argument of '{}'", shape.display),
                )?;
                roles.push(QueryArg::Bound);
            }
        }
    }
    let allocates = !free.is_empty();
    let result_type = match free.as_slice() {
        [] => typed.builtin_types().bool_,
        [single] => typed.type_table_mut().intern(CheckedType::Set {
            member_types: vec![*single],
        }),
        _ => typed
            .type_table_mut()
            .intern(CheckedType::Relation { columns: free }),
    };
    if allocates && !typed.capability_model().supports_container_growth() {
        return Err(located(
            TypecheckErrorKind::Unsupported,
            "a query with '_' builds a set or relation, which allocates; it requires the 'memo' capability model or higher",
            origin,
        ));
    }
    typed.record_logic_query(
        syntax_id,
        TypedLogicQuery {
            target,
            args: roles,
            result_type,
        },
    );
    typed.record_node_type(syntax_id, context.source_unit_id, result_type)?;
    Ok(TypedExpr::value(result_type))
}

/// Types every clause of an exec `log`.
pub(crate) fn type_log_decl(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
) -> Result<TypedExpr, TypecheckError> {
    let AstNode::LogDecl {
        syntax_id, clauses, ..
    } = node
    else {
        return Ok(TypedExpr::none());
    };
    let scope_id = syntax_id
        .and_then(|id| resolved.scope_for_syntax(id))
        .ok_or_else(|| {
            located(
                TypecheckErrorKind::Internal,
                "logical lost its scope",
                node_origin(resolved, node),
            )
        })?;
    let clause_context = TypeContext {
        scope_id,
        ..context
    };
    for clause in clauses {
        type_formula(typed, resolved, clause_context, &clause.body, true)?;
    }
    Ok(TypedExpr::none())
}

fn outside_datalog(
    resolved: &ResolvedProgram,
    node: &AstNode,
    message: impl Into<String>,
) -> TypecheckError {
    located(
        TypecheckErrorKind::LogicOutsideDatalog,
        message,
        node_origin(resolved, node),
    )
}

/// Types a formula; `positive` is false under an odd number of `not`s.
fn type_formula(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    positive: bool,
) -> Result<(), TypecheckError> {
    let node = strip_comments(node);
    match node {
        AstNode::BinaryOp {
            op: BinaryOperator::And | BinaryOperator::Or,
            left,
            right,
        } => {
            type_formula(typed, resolved, context, left, positive)?;
            type_formula(typed, resolved, context, right, positive)
        }
        AstNode::UnaryOp {
            op: UnaryOperator::Not,
            operand,
        } => type_formula(typed, resolved, context, operand, !positive),
        AstNode::Quantified {
            quantifier: Quantifier::Exi,
            syntax_id,
            binders,
            body,
        } => {
            if !positive {
                return Err(outside_datalog(
                    resolved,
                    node,
                    "'not' cannot wrap 'exi' in an executable 'log'; write 'not r(x, _)' for \"no r(x, y) for any y\"",
                ));
            }
            let scope_id = syntax_id
                .and_then(|id| resolved.scope_for_syntax(id))
                .ok_or_else(|| located(TypecheckErrorKind::Internal, "'exi' lost its scope", node_origin(resolved, node)))?;
            type_binders(typed, resolved, context, scope_id, binders)?;
            type_formula(
                typed,
                resolved,
                TypeContext {
                    scope_id,
                    ..context
                },
                body,
                positive,
            )
        }
        AstNode::Quantified {
            quantifier: Quantifier::All,
            ..
        } => Err(outside_datalog(
            resolved,
            node,
            "'all' belongs to 'log[gho]' and theorems; an executable 'log' is Datalog and cannot quantify universally",
        )),
        AstNode::Connective { op, .. } => Err(outside_datalog(
            resolved,
            node,
            format!(
                "'{}' belongs to 'log[gho]' and theorems; an executable 'log' is Datalog",
                match op {
                    Connective::Implies => "->",
                    Connective::Iff => "<->",
                }
            ),
        )),
        AstNode::FunctionCall { .. } | AstNode::QualifiedFunctionCall { .. }
            if relation_call(typed, resolved, node).is_some() =>
        {
            let (target, syntax_id, args) =
                relation_call(typed, resolved, node).expect("checked by the guard");
            type_goal(typed, resolved, context, target, args, Some(syntax_id), node)
        }
        AstNode::BinaryOp {
            op:
                BinaryOperator::Eq
                | BinaryOperator::Ne
                | BinaryOperator::Lt
                | BinaryOperator::Le
                | BinaryOperator::Gt
                | BinaryOperator::Ge,
            left,
            right,
        } => type_comparison(typed, resolved, context, node, left, right),
        _ => {
            let bool_type = typed.builtin_types().bool_;
            type_clause_value(typed, resolved, context, node, bool_type, "logical clause")
        }
    }
}

fn type_binders(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    scope_id: fol_resolver::ScopeId,
    binders: &[Parameter],
) -> Result<(), TypecheckError> {
    for binder in binders {
        let type_id = crate::decls::lower_type(typed, resolved, scope_id, &binder.param_type)?;
        let apparent = apparent_type_id(typed, type_id)?;
        let origin = binder
            .syntax_id
            .and_then(|id| resolved.syntax_index().origin(id).cloned());
        if crate::logic::column_type(typed.type_table(), apparent).is_none() {
            return Err(located(
                TypecheckErrorKind::LogicUnorderedColumn,
                crate::decls::unordered_column_message(
                    typed,
                    type_id,
                    &format!("'exi' variable '{}'", binder.name),
                ),
                origin,
            ));
        }
        let symbol = crate::decls::find_symbol_id_in_scope(
            resolved,
            context.source_unit_id,
            scope_id,
            &[SymbolKind::Parameter],
            &binder.name,
        )?;
        crate::decls::record_symbol_type(typed, symbol, apparent)?;
    }
    Ok(())
}

fn type_comparison(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    node: &AstNode,
    left: &AstNode,
    right: &AstNode,
) -> Result<(), TypecheckError> {
    if is_wildcard(left) || is_wildcard(right) {
        return Err(located(
            TypecheckErrorKind::InvalidInput,
            "'_' is a goal argument; a comparison needs values on both sides",
            node_origin(resolved, node),
        ));
    }
    // A literal side takes its type from the other side, so type a non-literal
    // side first.
    let (first, second) = if matches!(strip_comments(left), AstNode::Literal(_)) {
        (right, left)
    } else {
        (left, right)
    };
    let first_type = clause_operand_type(
        typed,
        resolved,
        context,
        first,
        None,
        "clause comparison operand",
    )?;
    if crate::logic::column_type(typed.type_table(), first_type).is_none() {
        return Err(located(
            TypecheckErrorKind::LogicUnorderedColumn,
            crate::decls::unordered_column_message(
                typed,
                first_type,
                "a clause comparison operand",
            ),
            node_origin(resolved, first),
        ));
    }
    type_clause_value(
        typed,
        resolved,
        context,
        second,
        first_type,
        &format!(
            "clause comparison against '{}'",
            describe_type(typed, first_type)
        ),
    )
}

/// A relation goal inside a clause.
fn type_goal(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    target: LogicTarget,
    args: &[AstNode],
    syntax_id: Option<SyntaxNodeId>,
    node: &AstNode,
) -> Result<(), TypecheckError> {
    let origin = call_origin(resolved, node);
    if let LogicTarget::Value(symbol) = target {
        check_goal_value(resolved, symbol, origin.clone())?;
    }
    let shape = relation_shape(typed, resolved, target)?;
    if args.len() != shape.params.len() {
        return Err(arity_error(&shape, args.len(), "goal", origin));
    }
    for (param, arg) in shape.params.iter().zip(args) {
        match *param {
            ShapeParam::Relation(expected) => {
                type_relation_argument(typed, resolved, context, &shape.display, arg, expected)?
            }
            ShapeParam::Column(_) if is_wildcard(arg) => {}
            ShapeParam::Column(expected) => type_clause_value(
                typed,
                resolved,
                context,
                arg,
                expected,
                &format!("goal argument of '{}'", shape.display),
            )?,
        }
    }
    if let Some(syntax_id) = syntax_id {
        let bool_type = typed.builtin_types().bool_;
        typed.record_node_type(syntax_id, context.source_unit_id, bool_type)?;
    }
    Ok(())
}

/// A relation goal reads a relation parameter or an immutable global, of
/// this package or a dependency; a mutable relation reaches a rule only as an
/// argument.
fn check_goal_value(
    resolved: &ResolvedProgram,
    symbol: SymbolId,
    origin: Option<SyntaxOrigin>,
) -> Result<(), TypecheckError> {
    let Some(resolved_symbol) = resolved.symbol(symbol) else {
        return Ok(());
    };
    if resolved_symbol.kind == SymbolKind::ValueBinding && resolved_symbol.is_mutable {
        let name = &resolved_symbol.name;
        return Err(located(
            TypecheckErrorKind::InvalidInput,
            format!("'{name}' is mutable, and a rule never reads ambient mutable state; pass it to the 'log' as a relation parameter instead"),
            origin,
        ));
    }
    Ok(())
}

/// The syntax id, spelling, and reference kind of a plain or qualified name.
pub(crate) fn relation_name(node: &AstNode) -> Option<(SyntaxNodeId, String, ReferenceKind)> {
    match strip_comments(node) {
        AstNode::Identifier {
            syntax_id: Some(syntax_id),
            name,
        } => Some((*syntax_id, name.clone(), ReferenceKind::Identifier)),
        AstNode::QualifiedIdentifier { path } => Some((
            path.syntax_id()?,
            path.joined(),
            ReferenceKind::QualifiedIdentifier,
        )),
        _ => None,
    }
}

/// A relation argument inside a clause names a relation parameter, an
/// immutable global relation, or a `log` that takes no relation parameters.
fn type_relation_argument(
    typed: &mut TypedProgram,
    resolved: &ResolvedProgram,
    context: TypeContext,
    callee: &str,
    arg: &AstNode,
    expected: CheckedTypeId,
) -> Result<(), TypecheckError> {
    let origin = node_origin(resolved, arg);
    let Some((syntax_id, name, kind)) = relation_name(arg) else {
        return Err(outside_datalog(
            resolved,
            arg,
            format!("a relation argument of '{callee}' inside a clause names a relation"),
        ));
    };
    let symbol = resolved
        .reference_at(syntax_id, kind)
        .and_then(|reference| reference.resolved)
        .ok_or_else(|| {
            located(
                TypecheckErrorKind::InvalidInput,
                format!("relation argument '{name}' is not resolved"),
                origin.clone(),
            )
        })?;
    let columns = if let Some(signature) = typed.log_signature(symbol) {
        if signature.relation_params().next().is_some() {
            return Err(located(
                TypecheckErrorKind::InvalidInput,
                format!(
                    "'{name}' takes relation parameters of its own, so it cannot be passed as a relation argument"
                ),
                origin,
            ));
        }
        relation_columns(typed, signature.relation_type)
    } else {
        check_goal_value(resolved, symbol, origin.clone())?;
        relation_columns_of_symbol(typed, symbol)
    };
    let Some(columns) = columns else {
        return Err(located(
            TypecheckErrorKind::IncompatibleType,
            format!("relation argument '{name}' of '{callee}' is not a relation"),
            origin,
        ));
    };
    let actual = typed
        .type_table_mut()
        .intern(CheckedType::Relation { columns });
    ensure_assignable(
        typed,
        expected,
        actual,
        format!("relation argument '{name}' of '{callee}'"),
        origin,
    )?;
    typed.record_node_type(syntax_id, context.source_unit_id, actual)?;
    Ok(())
}
