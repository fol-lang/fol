pub(crate) mod asm_object;
mod build;
mod c_archive;
mod freestanding;
mod runtime;
mod runtime_cache;
mod skeleton;
mod tests;
pub(crate) mod wasm;

pub use asm_object::emit_workspace_asm_objects;
pub use build::{
    backend_build_paths, build_generated_crate_with_auxiliary_plan,
    build_generated_crate_with_rustc, build_generated_crate_with_rustc_args,
    build_runtime_rlib_with_rustc, emit_backend_artifact, prepare_backend_build_paths,
    prepare_generated_build_dir, summarize_emitted_artifact, write_generated_crate,
};
pub use runtime::{
    backend_runtime_build_dir, backend_runtime_manifest_path,
    backend_runtime_manifest_path_with_override, backend_runtime_source_entry,
    backend_runtime_source_entry_with_override, backend_runtime_source_root,
    backend_runtime_source_root_with_override, prepare_backend_runtime_build_dir,
};
#[allow(unused_imports)]
pub use skeleton::{
    emit_cargo_toml, emit_generated_crate_skeleton, emit_generated_crate_skeleton_for_config,
    emit_main_rs, emit_main_rs_for_config, emit_namespace_module_shells,
    emit_namespace_module_shells_for_config, emit_package_module_shells,
    ENTRY_ARG_USAGE_EXIT_STATUS,
};
