use super::cursor::{LoweredValue, RoutineCursor};
use fol_parser::ast::{AstNode, Literal};

/// An index of a compound assignment, which stands in the place that is written
/// and in the same place that is read. Both use one value.
pub(crate) struct SharedIndex {
    nodes: [*const AstNode; 2],
    value: Option<LoweredValue>,
}

/// The indexes that 'place op= value' has twice. The parser puts a copy of the
/// place in front of the operator, so the two are equal down to their ids.
pub(crate) fn shared_indexes(target: &AstNode, value: &AstNode) -> Vec<SharedIndex> {
    let mut shared = Vec::new();
    if let AstNode::BinaryOp { left, .. } = value {
        if left.as_ref() == target {
            let (mut written, mut read) = (Vec::new(), Vec::new());
            collect_indexes(target, &mut written);
            collect_indexes(left, &mut read);
            for (written, read) in written.into_iter().zip(read) {
                shared.push(SharedIndex {
                    nodes: [written, read],
                    value: None,
                });
            }
        }
    }
    shared
}

fn collect_indexes<'a>(mut place: &'a AstNode, found: &mut Vec<&'a AstNode>) {
    loop {
        place = match place {
            AstNode::Commented { node, .. } => node,
            AstNode::FieldAccess { object, .. } => object,
            AstNode::IndexAccess { container, index } => {
                let index = without_comments(index);
                if !matches!(
                    index,
                    AstNode::Literal(Literal::Integer(_)) | AstNode::Identifier { .. }
                ) {
                    found.push(index);
                }
                container
            }
            _ => return,
        };
    }
}

fn without_comments(mut node: &AstNode) -> &AstNode {
    while let AstNode::Commented { node: inner, .. } = node {
        node = inner;
    }
    node
}

impl RoutineCursor<'_> {
    /// The value of an index that has been computed for the written place.
    pub(crate) fn shared_index(&self, node: &AstNode) -> Option<LoweredValue> {
        self.shared_indexes
            .iter()
            .find(|shared| shared.nodes.contains(&std::ptr::from_ref(node)))
            .and_then(|shared| shared.value)
    }

    pub(crate) fn keep_shared_index(&mut self, node: &AstNode, value: LoweredValue) {
        for shared in &mut self.shared_indexes {
            if shared.nodes.contains(&std::ptr::from_ref(node)) {
                shared.value = Some(value);
            }
        }
    }
}
