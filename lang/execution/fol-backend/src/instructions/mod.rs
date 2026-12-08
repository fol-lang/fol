mod helpers;
pub(crate) mod portable_callback;
mod render;

#[cfg(test)]
mod tests;

pub(crate) use helpers::{
    is_optional_borrow_slot, render_borrow_or_local_name, render_global_init_expr,
    render_global_path, render_local_name, render_mutex_guard_name, render_routine_path,
    render_type_default_expr_in_workspace, resolve_routine_decl, validate_global_storage_type,
    LastUseMoveKind,
};
pub(crate) use render::{
    reads_relation_position, relation_walk_name, render_core_instruction_for_execution,
    render_core_instruction_for_execution_with_moves,
};
pub use render::{render_core_instruction, render_core_instruction_in_workspace};
