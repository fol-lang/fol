mod helpers;
pub(crate) mod portable_callback;
mod render;

#[cfg(test)]
mod tests;

pub(crate) use helpers::{
    current_hoisted_slices, hoisted_slice_for, is_const_global, is_optional_borrow_slot,
    render_borrow_or_local_name, render_global_init_expr, render_global_path, render_local_name,
    render_mutex_guard_name, render_result_assignment, render_routine_path,
    render_type_default_expr_in_workspace, resolve_routine_decl, validate_global_storage_type,
    with_direct_borrows, with_hoisted_slices, LastUseMoveKind,
};
#[cfg(test)]
pub(crate) use render::render_core_instruction_for_execution;
pub(crate) use render::{
    reads_relation_position, reads_set_position, relation_walk_name,
    render_core_instruction_for_execution_with_cache, set_walk_name,
};
pub use render::{render_core_instruction, render_core_instruction_in_workspace};
