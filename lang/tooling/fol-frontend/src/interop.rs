use crate::{
    compile::FrontendArtifactExecutionSelection, FrontendConfig, FrontendError, FrontendErrorKind,
    FrontendResult,
};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

pub(crate) struct PreparedH7Interop {
    pub backend_plan: fol_backend::BackendAuxiliaryRustPlan,
    pub reports: Vec<fol_interop::H7InteropReport>,
    pub linked_imports: std::sync::Arc<fol_abi::LinkedImportSet>,
}

pub(crate) fn prepare_h7_interop_for_selection(
    selection: &FrontendArtifactExecutionSelection,
    config: &FrontendConfig,
    output_root: &Path,
    resolved_imports: &BTreeMap<String, fol_interop::H7ResolvedCImport>,
) -> FrontendResult<Option<PreparedH7Interop>> {
    let Some(binding) = selection.graph_binding.as_ref() else {
        if selection.c_imports.is_empty() {
            return Ok(None);
        }
        return Err(invalid_input(
            "C imports require an authoritative build-graph artifact binding",
        ));
    };
    let graph_imports = binding
        .graph
        .c_imports_for(binding.artifact_id)
        .cloned()
        .collect::<Vec<_>>();
    if graph_imports.is_empty() && selection.c_imports.is_empty() {
        return Ok(None);
    }
    if graph_imports != selection.c_imports {
        return Err(invalid_input(
            "selected C imports do not match the authoritative build graph",
        ));
    }

    let artifact = binding
        .graph
        .artifact(binding.artifact_id)
        .ok_or_else(|| invalid_input("selected C import references an unknown graph artifact"))?;
    let graph_capability_model = match artifact.fol_model {
        fol_package::build_artifact::BuildArtifactFolModel::Core => {
            fol_backend::BackendFolModel::Core
        }
        fol_package::build_artifact::BuildArtifactFolModel::Memo => {
            fol_backend::BackendFolModel::Memo
        }
    };
    if selection
        .c_imports
        .iter()
        .any(|import| import.artifact_id != artifact.id)
        || artifact.name != selection.label
        || artifact.target != selection.target
        || artifact.optimize != selection.optimize
        || graph_capability_model != selection.capability_model
        || selection.root_module.as_deref() != Some(artifact.root_module.as_str())
    {
        return Err(invalid_input(
            "selected C import artifact identity drifted from its authoritative graph",
        ));
    }
    if !fol_interop::is_certified_interop_target(selection.target.as_str())
        && !fol_interop::is_cortex_m_static_import_artifact(artifact)
    {
        return Err(invalid_input(format!(
            "C import target '{}' is not certified; expected one of {}",
            selection.target,
            fol_interop::CERTIFIED_INTEROP_TARGETS.join(", ")
        )));
    }
    if !matches!(
        selection.optimize,
        fol_package::BuildOptimizeMode::Debug | fol_package::BuildOptimizeMode::ReleaseSafe
    ) {
        return Err(invalid_input(format!(
            "C imports require debug or release-safe optimization, not {}",
            selection.optimize.as_str()
        )));
    }

    let compiler = resolve_interop_compiler(selection.c_imports[0].compiler.as_deref(), config)?;
    let mut per_alias_compilers: BTreeMap<String, PathBuf> = BTreeMap::new();
    for import in &selection.c_imports {
        if let Some(declared) = import.compiler.as_deref() {
            let resolved = resolve_interop_compiler(Some(declared), config)?;
            per_alias_compilers.insert(import.alias.clone(), resolved);
        }
    }
    let temporary_parent = resolve_interop_temporary_parent(&selection.package_root, config)?;
    if !normalized_absolute(&selection.package_root) || !normalized_absolute(output_root) {
        return Err(invalid_input(
            "C import package and build roots must be normalized absolute paths",
        ));
    }
    std::fs::create_dir_all(output_root).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "failed to establish C import build root '{}': {error}",
                output_root.display()
            ),
        )
    })?;

    let generated_output_root = output_root.join("interop-generated");
    let compiler_refs: BTreeMap<String, &Path> = per_alias_compilers
        .iter()
        .map(|(alias, path)| (alias.clone(), path.as_path()))
        .collect();
    let mut request = fol_interop::H7InteropRequest::new(
        &binding.graph,
        binding.artifact_id,
        &selection.package_root,
        &compiler,
        &temporary_parent,
        &generated_output_root,
    );
    if !resolved_imports.is_empty() {
        request = request.with_resolved_imports(resolved_imports.clone());
    }
    if !compiler_refs.is_empty() {
        request = request.with_compilers(compiler_refs);
    }
    let build = fol_interop::prepare_h7_interop(request).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("certified C import pipeline failed: {error}"),
        )
    })?;

    let profile = selection.backend_build_profile();
    let mut crates = Vec::with_capacity(build.raw_crates().len() + 1);
    let mut raw_crate_names = Vec::with_capacity(build.raw_crates().len());
    for raw in build.raw_crates() {
        crates.push(
            fol_backend::BackendAuxiliaryRustCrate::try_new(
                raw.name(),
                raw.root().join("src/lib.rs"),
                Vec::new(),
            )
            .map_err(backend_plan_error)?,
        );
        raw_crate_names.push(raw.name().to_owned());
    }
    let anchor_crate = fol_backend::BackendAuxiliaryRustCrate::try_new(
        build.anchor_crate_name(),
        build.anchor_crate_root().join("src/lib.rs"),
        raw_crate_names,
    )
    .map_err(backend_plan_error)?;
    crates.push(anchor_crate);
    let entry_call = if build.is_anchor_smoke() {
        Some(
            fol_backend::BackendMainEntryCall::try_new_with_result_observation(
                build.anchor_crate_name(),
                vec![build.anchor_function_name().to_owned()],
                fol_backend::BackendMainEntryResultObservation::StdoutI32,
            )
            .map_err(backend_plan_error)?,
        )
    } else {
        None
    };
    let mut backend_plan = fol_backend::BackendAuxiliaryRustPlan::try_new(
        selection.target.clone(),
        profile,
        crates,
        entry_call,
        build.rustc_link_arguments().to_vec(),
    )
    .map_err(backend_plan_error)?
    .with_late_native_objects(build.has_late_native_objects());
    if let Some((provider, sha256)) = build.bundled_archive() {
        backend_plan = backend_plan
            .with_bundled_static_archive(provider.to_path_buf(), sha256)
            .map_err(backend_plan_error)?;
    }

    Ok(Some(PreparedH7Interop {
        backend_plan,
        reports: build.reports().to_vec(),
        linked_imports: std::sync::Arc::new(build.linked_imports().clone()),
    }))
}

/// Resolves the C compiler for interop: `build.fol` `compiler`, then `FOL_INTEROP_GCC`,
/// then canonicalized `gcc` or `clang` on `PATH`.
pub(crate) fn resolve_interop_compiler(
    declared: Option<&str>,
    config: &FrontendConfig,
) -> FrontendResult<PathBuf> {
    if let Some(raw) = declared {
        let path = Path::new(raw);
        if !normalized_absolute(path) {
            return Err(invalid_input(format!(
                "C import compiler must be a normalized absolute path, got '{}'",
                path.display()
            )));
        }
        return path.canonicalize().map_err(|error| {
            invalid_input(format!(
                "could not resolve C import compiler '{}': {error}",
                path.display()
            ))
        });
    }
    if let Some(path) = config.interop_compiler_override.as_deref() {
        if !normalized_absolute(path) {
            return Err(invalid_input(format!(
                "FOL_INTEROP_GCC must be a normalized absolute path, got '{}'",
                path.display()
            )));
        }
        return Ok(path.to_path_buf());
    }
    if let Some(found) = find_compiler_on_path(&["gcc", "clang"]) {
        return Ok(found);
    }
    Err(invalid_input(
        "could not locate a C compiler ('gcc' or 'clang') on PATH; install gcc/clang or set FOL_INTEROP_GCC",
    ))
}

/// Resolves the interop temporary parent: `FOL_INTEROP_TEMP`, or `<package_root>/.fol/tmp`.
pub(crate) fn resolve_interop_temporary_parent(
    package_root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<PathBuf> {
    if let Some(path) = config.interop_temporary_parent_override.as_deref() {
        if !normalized_absolute(path) {
            return Err(invalid_input(format!(
                "FOL_INTEROP_TEMP must be a normalized absolute path, got '{}'",
                path.display()
            )));
        }
        return Ok(path.to_path_buf());
    }
    let canonical_root = package_root.canonicalize().map_err(|error| {
        invalid_input(format!(
            "failed to resolve package root '{}': {error}",
            package_root.display()
        ))
    })?;
    let temp_dir = canonical_root.join(".fol").join("tmp");
    std::fs::create_dir_all(&temp_dir).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "failed to create interop temporary directory '{}': {error}",
                temp_dir.display()
            ),
        )
    })?;
    temp_dir.canonicalize().map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "failed to canonicalize interop temporary directory '{}': {error}",
                temp_dir.display()
            ),
        )
    })
}

fn find_compiler_on_path(names: &[&str]) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for name in names {
        for dir in std::env::split_paths(&path_var) {
            let candidate = dir.join(name);
            if candidate.is_file() {
                if let Ok(canonical) = candidate.canonicalize() {
                    return Some(canonical);
                }
            }
        }
    }
    None
}

fn normalized_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)))
        && path.as_os_str() == path.components().collect::<PathBuf>().as_os_str()
}

fn backend_plan_error(error: fol_backend::BackendError) -> FrontendError {
    FrontendError::new(
        FrontendErrorKind::CommandFailed,
        format!("could not construct checked C import backend plan: {error}"),
    )
}

fn invalid_input(message: impl Into<String>) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::{normalized_absolute, prepare_h7_interop_for_selection};
    use crate::compile::{FrontendArtifactExecutionSelection, FrontendArtifactGraphBinding};
    use crate::FrontendConfig;
    use std::path::{Path, PathBuf};

    fn provider_declaration() -> fol_package::BuildCImportDeclaration {
        fol_package::BuildCImportDeclaration {
            alias: "provider".to_owned(),
            header: "native/provider.h".to_owned(),
            provider: "native/provider.o".to_owned(),
            provider_kind: Some(fol_package::BuildCImportProviderKind::Object),
            ..fol_package::BuildCImportDeclaration::default()
        }
    }

    #[test]
    fn interop_configuration_paths_are_normalized_absolute() {
        assert!(normalized_absolute(Path::new("/tmp/fol-interop")));
        assert!(!normalized_absolute(Path::new("tmp/fol-interop")));
        assert!(!normalized_absolute(Path::new("/tmp/../fol-interop")));
        assert!(!normalized_absolute(Path::new("/tmp/./fol-interop")));
    }

    #[test]
    fn target_mismatch_fails_before_output_or_tool_io() {
        let mut graph = fol_package::BuildGraph::new();
        let target = fol_types::ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap();
        let artifact_id = graph.add_configured_artifact(
            fol_package::BuildArtifactKind::Executable,
            "app",
            "src/main.fol",
            fol_package::build_artifact::BuildArtifactFolModel::Core,
            target.clone(),
            fol_package::BuildOptimizeMode::Debug,
        );
        let c_import = graph
            .add_c_import(artifact_id, provider_declaration())
            .unwrap();
        let selection = FrontendArtifactExecutionSelection {
            package_root: PathBuf::from("/definitely/missing/fol-h7-package"),
            label: "app".to_owned(),
            root_module: Some("src/main.fol".to_owned()),
            artifact_capabilities: Vec::new(),
            capability_model: fol_backend::BackendFolModel::Core,
            fol_model: fol_backend::BackendFolModel::Core,
            has_bundled_std: false,
            target,
            optimize: fol_package::BuildOptimizeMode::Debug,
            c_imports: vec![c_import],
            graph_binding: Some(FrontendArtifactGraphBinding { graph, artifact_id }),
            linked: Vec::new(),
        };
        let output =
            std::env::temp_dir().join(format!("fol-h7-target-reject-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&output);

        let error = prepare_h7_interop_for_selection(
            &selection,
            &FrontendConfig::default(),
            &output,
            &std::collections::BTreeMap::new(),
        )
        .err()
        .expect("unsupported target must fail");

        assert!(error.message().contains("is not certified"));
        assert!(!output.exists());
    }

    #[test]
    fn graph_model_and_label_mismatches_fail_before_output_or_tool_io() {
        for (case, label, capability_model) in [
            ("label", "different-app", fol_backend::BackendFolModel::Core),
            ("model", "app", fol_backend::BackendFolModel::Memo),
        ] {
            let mut graph = fol_package::BuildGraph::new();
            let target =
                fol_types::ResolvedTarget::resolve(fol_interop::CERTIFIED_INTEROP_TARGETS[0])
                    .unwrap();
            let artifact_id = graph.add_configured_artifact(
                fol_package::BuildArtifactKind::Executable,
                "app",
                "src/main.fol",
                fol_package::build_artifact::BuildArtifactFolModel::Core,
                target.clone(),
                fol_package::BuildOptimizeMode::Debug,
            );
            let c_import = graph
                .add_c_import(artifact_id, provider_declaration())
                .unwrap();
            let selection = FrontendArtifactExecutionSelection {
                package_root: PathBuf::from("/definitely/missing/fol-h7-package"),
                label: label.to_owned(),
                root_module: Some("src/main.fol".to_owned()),
                artifact_capabilities: Vec::new(),
                capability_model,
                fol_model: capability_model,
                has_bundled_std: false,
                target,
                optimize: fol_package::BuildOptimizeMode::Debug,
                c_imports: vec![c_import],
                graph_binding: Some(FrontendArtifactGraphBinding { graph, artifact_id }),
                linked: Vec::new(),
            };
            let output = std::env::temp_dir().join(format!(
                "fol-h7-{case}-identity-reject-{}",
                std::process::id()
            ));
            let _ = std::fs::remove_dir_all(&output);

            let error = prepare_h7_interop_for_selection(
                &selection,
                &FrontendConfig::default(),
                &output,
                &std::collections::BTreeMap::new(),
            )
            .err()
            .expect("graph identity mismatch must fail");

            assert!(
                error
                    .message()
                    .contains("artifact identity drifted from its authoritative graph"),
                "{case} mismatch failed at the wrong boundary: {error}"
            );
            assert!(!output.exists(), "{case} mismatch performed output I/O");
        }
    }
}
