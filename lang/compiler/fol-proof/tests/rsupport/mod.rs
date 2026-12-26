//! Test support for reflection: FOL source to lowered IR, and building binaries.

#![allow(dead_code)]

use std::path::{Path, PathBuf};

use fol_lower::LoweredWorkspace;

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../..")
}

pub fn library_root() -> PathBuf {
    repo_root().join("lang/library")
}

/// Parses, resolves, typechecks, and lowers the package at `path` (a file or folder).
pub fn lower_path(path: &Path) -> Result<LoweredWorkspace, String> {
    let text = path.to_str().ok_or("non-utf-8 path")?;
    let mut stream = if path.is_dir() {
        fol_stream::FileStream::from_folder(text).map_err(|e| format!("{e:?}"))?
    } else {
        fol_stream::FileStream::from_file(text).map_err(|e| format!("{e:?}"))?
    };
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .map_err(|e| format!("parse: {e:?}"))?;
    let config = fol_package::PackageConfig {
        std_root: Some(library_root().join("std").display().to_string()),
        package_store_root: Some(library_root().display().to_string()),
        package_cache_root: None,
        package_git_cache_root: None,
    };
    let prepared = fol_package::PackageSession::with_config(config)
        .prepare_entry_package(syntax)
        .map_err(|e| format!("prepare: {e:?}"))?;
    let resolved = fol_resolver::resolve_prepared_workspace_with_config(
        prepared,
        fol_resolver::ResolverConfig {
            std_root: Some(library_root().join("std").display().to_string()),
            package_store_root: Some(library_root().display().to_string()),
            c_imports: Vec::new(),
            allowed_std_submodules: None,
        },
    )
    .map_err(|e| format!("resolve: {e:?}"))?;
    let typed = fol_typecheck::Typechecker::new()
        .check_resolved_workspace(resolved)
        .map_err(|e| format!("typecheck: {e:?}"))?;
    fol_lower::Lowerer::new()
        .lower_typed_workspace(typed)
        .map_err(|e| format!("lower: {e:?}"))
}

/// The proof input of the package at `path`, and its lowered workspace when
/// every exec pass accepts it.
pub fn front_path(
    path: &Path,
) -> Result<
    (
        fol_proof::front::ProofInput,
        Result<LoweredWorkspace, String>,
    ),
    String,
> {
    let text = path.to_str().ok_or("non-utf-8 path")?;
    let mut stream = if path.is_dir() {
        fol_stream::FileStream::from_folder(text).map_err(|e| format!("{e:?}"))?
    } else {
        fol_stream::FileStream::from_file(text).map_err(|e| format!("{e:?}"))?
    };
    let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    let syntax = parser
        .parse_package(&mut lexer)
        .map_err(|e| format!("parse: {e:?}"))?;
    let config = fol_package::PackageConfig {
        std_root: Some(library_root().join("std").display().to_string()),
        package_store_root: Some(library_root().display().to_string()),
        package_cache_root: None,
        package_git_cache_root: None,
    };
    let prepared = fol_package::PackageSession::with_config(config)
        .prepare_entry_package(syntax)
        .map_err(|e| format!("prepare: {e:?}"))?;
    let resolved = fol_resolver::resolve_prepared_workspace_with_config(
        prepared,
        fol_resolver::ResolverConfig {
            std_root: Some(library_root().join("std").display().to_string()),
            package_store_root: Some(library_root().display().to_string()),
            c_imports: Vec::new(),
            allowed_std_submodules: None,
        },
    )
    .map_err(|e| format!("resolve: {e:?}"))?;
    let input = fol_proof::front::collect(&resolved);
    let lowered = fol_typecheck::Typechecker::new()
        .check_resolved_workspace(resolved)
        .map_err(|e| format!("typecheck: {e:?}"))
        .and_then(|typed| {
            fol_lower::Lowerer::new()
                .lower_typed_workspace(typed)
                .map_err(|e| format!("lower: {e:?}"))
        });
    Ok((input, lowered))
}

/// The compiled object of `lowered`.
pub fn object_bytes(
    lowered: &fol_lower::LoweredWorkspace,
    config: &fol_backend::BackendConfig,
) -> Vec<u8> {
    let session = fol_backend::BackendSession::new(lowered.clone());
    let plan = fol_backend::direct::check_direct_eligibility(&session, config).expect("eligible");
    fol_backend::direct::emit_native_object(&session, config, &plan).expect("object")
}

/// The names in the compiled object of `lowered` that start with `prefix`.
pub fn object_names(
    lowered: &fol_lower::LoweredWorkspace,
    config: &fol_backend::BackendConfig,
    prefix: &str,
) -> std::collections::BTreeSet<String> {
    object_bytes(lowered, config)
        .split(|byte| !byte.is_ascii_graphic())
        .filter_map(|word| std::str::from_utf8(word).ok())
        .filter(|word| word.starts_with(prefix))
        .map(str::to_owned)
        .collect()
}
