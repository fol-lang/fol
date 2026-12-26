mod node;
mod references;
mod resolve;
mod scope;

pub use node::{traverse_node, traverse_top_level_item};
pub use resolve::closest_name;

use crate::{
    collect::top_level_scope_id, model::ResolvedProgram, ResolverError, ResolverSession,
    SourceUnitId,
};
use std::collections::HashSet;

pub fn collect_routine_scopes(
    session: &mut ResolverSession,
    program: &mut ResolvedProgram,
) -> Result<(), Vec<ResolverError>> {
    let mut errors = Vec::new();
    let skip_build_units = session.loading_stack.len() > 1;
    let syntax = program.syntax_arc();
    for (source_unit_idx, syntax_unit) in syntax.source_units.iter().enumerate() {
        if skip_build_units && syntax_unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build {
            continue;
        }
        let source_unit_id = SourceUnitId(source_unit_idx);
        for item in &syntax_unit.items {
            let scope_id = match top_level_scope_id(program, source_unit_id, item) {
                Ok(id) => id,
                Err(error) => {
                    errors.push(error);
                    continue;
                }
            };
            let outer = std::mem::take(&mut session.failures);
            let result = traverse_top_level_item(session, program, source_unit_id, scope_id, item);
            let mut failures = std::mem::replace(&mut session.failures, outer);
            failures.extend(result.err());
            let origin = program.syntax_index().origin(item.node_id);
            let mut messages = HashSet::new();
            errors.extend(
                failures
                    .into_iter()
                    .filter(|error| messages.insert(error.message().to_string()))
                    .map(|error| error.or_origin(origin)),
            );
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}
