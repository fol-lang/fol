//! Which statements always leave the code around them.

use crate::TypedProgram;
use fol_parser::ast::{AstNode, WhenCase};

/// Whether `node` is a call of a routine that never returns.
pub fn never_returns(typed: &TypedProgram, node: &AstNode) -> bool {
    let syntax_id = match node {
        AstNode::Commented { node, .. } => return never_returns(typed, node),
        AstNode::FunctionCall { syntax_id, .. } | AstNode::MethodCall { syntax_id, .. } => {
            *syntax_id
        }
        AstNode::QualifiedFunctionCall { path, .. } => path.syntax_id(),
        _ => None,
    };
    syntax_id
        .and_then(|syntax_id| typed.typed_node(syntax_id))
        .is_some_and(|call| {
            call.recoverable_effect.is_none()
                && call.inferred_type == Some(typed.builtin_types().never)
        })
}

/// Whether a statement of `body` always leaves it.
fn body_always_leaves(typed: &TypedProgram, body: &[AstNode]) -> bool {
    body.iter().any(|node| always_leaves(typed, node))
}

/// Whether `cases` and `default` are arms that all leave.
pub fn arms_always_leave(
    typed: &TypedProgram,
    cases: &[WhenCase],
    default: Option<&[AstNode]>,
) -> bool {
    !cases.is_empty()
        && cases
            .iter()
            .all(|case| body_always_leaves(typed, case.body()))
        && default.is_none_or(|body| body_always_leaves(typed, body))
}

/// Whether `node` always leaves the code around it.
pub(crate) fn always_leaves(typed: &TypedProgram, node: &AstNode) -> bool {
    match node {
        AstNode::Commented { node, .. } => always_leaves(typed, node),
        AstNode::Return { .. } | AstNode::Break => true,
        AstNode::FunctionCall { name, .. } if name == "report" || name == "panic" => true,
        AstNode::Block { statements, .. } => body_always_leaves(typed, statements),
        AstNode::When { cases, default, .. } => arms_always_leave(typed, cases, default.as_deref()),
        AstNode::Select { arms, default, .. } => {
            default
                .as_deref()
                .is_some_and(|body| body_always_leaves(typed, body))
                && arms.iter().all(|arm| body_always_leaves(typed, &arm.body))
        }
        AstNode::Loop {
            condition, body, ..
        } => condition.never_ends(body),
        _ => never_returns(typed, node),
    }
}
