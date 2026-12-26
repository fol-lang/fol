//! Where the loan of a borrow binding is over on some of the ways ahead.

use super::helpers::strip_comments;
use crate::{
    leaving::always_leaves,
    loan_analysis::{case_parts, loop_test},
    CheckedType, TypedProgram,
};
use fol_parser::ast::{AstNode, LoopCondition, RoutineCapture, UnaryOperator};
use fol_resolver::{ReferenceKind, ResolvedProgram, SymbolId};

/// The key of a statement in the bodies that are being typed.
pub(crate) fn statement_key(statement: &AstNode) -> usize {
    std::ptr::from_ref(statement) as usize
}

/// The keys of the statements at any depth of `rest` from which no way leads to
/// a use of `binding`. There are none for a loan that `[end]` gives back on some
/// ways only.
pub(crate) fn statements_after_loan(
    typed: &TypedProgram,
    resolved: &ResolvedProgram,
    rest: &[AstNode],
    binding: SymbolId,
) -> Vec<usize> {
    let mut walk = Walk {
        typed,
        resolved,
        binding,
        noting: true,
        over: Vec::new(),
    };
    let holds = |node| walk.defers_use(node) || walk.may_give_back(strip_comments(node));
    if !rest.iter().any(holds) {
        walk.body(rest, false, false);
    }
    walk.over
}

struct Walk<'a> {
    typed: &'a TypedProgram,
    resolved: &'a ResolvedProgram,
    binding: SymbolId,
    noting: bool,
    over: Vec<usize>,
}

impl Walk<'_> {
    fn captured(&self, captures: &[RoutineCapture]) -> bool {
        captures
            .iter()
            .any(|capture| self.resolved.captured_symbol(capture) == Some(self.binding))
    }

    fn uses(&self, node: &AstNode) -> bool {
        let named = match node {
            AstNode::AnonymousFun { captures, .. }
            | AstNode::AnonymousPro { captures, .. }
            | AstNode::Dfr { captures, .. }
            | AstNode::Edf { captures, .. } => self.captured(captures),
            AstNode::Identifier {
                syntax_id: Some(syntax_id),
                ..
            } => self
                .resolved
                .reference_at(*syntax_id, ReferenceKind::Identifier)
                .is_some_and(|reference| reference.resolved == Some(self.binding)),
            AstNode::FunctionCall {
                syntax_id: Some(syntax_id),
                ..
            } => self
                .resolved
                .reference_at(*syntax_id, ReferenceKind::FunctionCall)
                .is_some_and(|reference| reference.resolved == Some(self.binding)),
            _ => false,
        };
        let mut used = named;
        node.for_each_child(&mut |child| used = used || self.uses(child));
        used
    }

    /// Whether `statement` calls a routine that is declared to never return.
    fn stops(&self, statement: &AstNode) -> bool {
        let AstNode::FunctionCall {
            syntax_id: Some(syntax_id),
            ..
        } = statement
        else {
            return false;
        };
        let declared = self
            .resolved
            .reference_at(*syntax_id, ReferenceKind::FunctionCall)
            .and_then(|reference| self.typed.typed_symbol(reference.resolved?)?.declared_type)
            .and_then(|type_id| self.typed.type_table().get(type_id));
        matches!(declared, Some(CheckedType::Routine(routine))
            if routine.error_type.is_none()
                && routine.return_type == Some(self.typed.builtin_types().never))
    }

    /// Whether a deferred block in `node` uses the binding.
    fn defers_use(&self, node: &AstNode) -> bool {
        if matches!(node, AstNode::Dfr { .. } | AstNode::Edf { .. }) {
            return self.uses(node);
        }
        let mut found = false;
        node.for_each_child(&mut |child| found = found || self.defers_use(child));
        found
    }

    /// Whether `statement` gives the loan back with `[end]` on some of its ways,
    /// which leaves the loan in place on the others.
    fn may_give_back(&self, statement: &AstNode) -> bool {
        let mut found = false;
        statement.for_each_child(&mut |child| {
            let child = strip_comments(child);
            found = found
                || matches!(child, AstNode::UnaryOp { op: UnaryOperator::GiveBack, operand }
                    if self.uses(operand))
                || self.may_give_back(child);
        });
        found
    }

    /// Whether a way from the start of `body` reaches a use, given whether one
    /// does from its end and from the end of the loop around it.
    fn body(&mut self, body: &[AstNode], after: bool, broken: bool) -> bool {
        let mut reached = after;
        for statement in body.iter().rev() {
            reached = self.statement(strip_comments(statement), reached, broken);
            if !reached && self.noting {
                self.over.push(statement_key(statement));
            }
        }
        reached
    }

    fn statement(&mut self, statement: &AstNode, after: bool, broken: bool) -> bool {
        match statement {
            AstNode::Block { statements, .. } => self.body(statements, after, broken),
            AstNode::When {
                expr,
                cases,
                default,
            } => {
                let mut reached = match default {
                    Some(body) => self.body(body, after, broken),
                    None => after,
                };
                for case in cases {
                    let (test, body) = case_parts(case);
                    reached |= self.body(body, after, broken);
                    reached |= test.is_some_and(|test| self.uses(test));
                }
                reached || self.uses(expr)
            }
            AstNode::Select { arms, default, .. } => {
                let mut reached = match default {
                    Some(body) => self.body(body, after, broken),
                    None => after,
                };
                for arm in arms {
                    reached |= self.body(&arm.body, after, broken);
                    reached |= self.uses(&arm.channel);
                }
                reached
            }
            AstNode::Loop {
                condition, body, ..
            } => self.rounds(condition, body, after),
            AstNode::Break => broken,
            _ => {
                self.uses(statement)
                    || after && !always_leaves(self.typed, statement) && !self.stops(statement)
                    || broken && statement.breaks_loop()
            }
        }
    }

    fn rounds(&mut self, condition: &LoopCondition, body: &[AstNode], after: bool) -> bool {
        let once = match condition {
            LoopCondition::Condition(_) => false,
            LoopCondition::Iteration { iterable, .. } => self.uses(iterable),
        };
        let ends = after && !condition.is_always_true();
        let mut next = ends || loop_test(condition).is_some_and(|test| self.uses(test));
        let noting = std::mem::replace(&mut self.noting, false);
        next |= self.body(body, next, after);
        self.noting = noting;
        if noting {
            self.body(body, next, after);
        }
        next || once
    }
}
