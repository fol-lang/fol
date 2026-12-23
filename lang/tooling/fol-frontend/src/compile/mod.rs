use crate::{
    FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult, FrontendConfig,
    FrontendError, FrontendErrorKind, FrontendProfile, FrontendResult, FrontendWorkspace,
};
use fol_build::{evaluate_build_source, BuildEvaluationInputs, BuildEvaluationRequest};
use std::{fs, path::Path};

mod source_install;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrontendArtifactExecutionSelection {
    pub package_root: std::path::PathBuf,
    pub label: String,
    pub root_module: Option<String>,
    pub artifact_capabilities: Vec<DeclaredArtifactCapability>,
    pub capability_model: fol_backend::BackendFolModel,
    pub fol_model: fol_backend::BackendFolModel,
    pub has_bundled_std: bool,
    pub target: fol_types::ResolvedTarget,
    pub optimize: fol_package::BuildOptimizeMode,
    pub c_imports: Vec<fol_package::BuildCImportAttachment>,
    pub graph_binding: Option<FrontendArtifactGraphBinding>,
    /// The artifacts of the same graph that this one links, providers first.
    pub linked: Vec<FrontendArtifactExecutionSelection>,
}

impl FrontendArtifactExecutionSelection {
    fn artifact_key(&self) -> Option<(std::path::PathBuf, fol_package::BuildArtifactId)> {
        let binding = self.graph_binding.as_ref()?;
        Some((self.package_root.clone(), binding.artifact_id))
    }

    /// Whether this selection produces something with a `main`.
    ///
    /// A library or object has none, and looking for one turns a correct
    /// artifact into a build error.
    pub(crate) fn requires_entry_point(&self) -> bool {
        self.resolved_plan()
            .map(|plan| plan.kind.is_executable())
            .unwrap_or(true)
    }

    /// The resolved plan for this selection.
    ///
    /// Derived from the graph binding on demand rather than stored beside it,
    /// so the plan cannot drift from the graph it describes. A selection with
    /// no graph binding -- a whole-package build with no evaluated artifact --
    /// has no plan, and says so rather than inventing one.
    pub(crate) fn resolved_plan(&self) -> Option<fol_package::ResolvedArtifactPlan> {
        let binding = self.graph_binding.as_ref()?;
        let provenance = fol_package::ResolvedProvenance {
            package_name: self.label.clone(),
            package_version: String::new(),
            build_source: self.package_root.join("build.fol").display().to_string(),
        };
        fol_package::resolve_graph_artifacts(&binding.graph, &provenance)
            .into_iter()
            .nth(binding.artifact_id.index())
    }

    pub(crate) fn backend_build_profile(&self) -> fol_backend::BackendBuildProfile {
        backend_build_profile_for_optimize(self.optimize)
    }

    fn output_profile(&self) -> FrontendProfile {
        match self.backend_build_profile() {
            fol_backend::BackendBuildProfile::Debug => FrontendProfile::Debug,
            fol_backend::BackendBuildProfile::Release
            | fol_backend::BackendBuildProfile::ReleaseFast
            | fol_backend::BackendBuildProfile::ReleaseSmall => FrontendProfile::Release,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrontendArtifactGraphBinding {
    pub graph: fol_package::BuildGraph,
    pub artifact_id: fol_package::BuildArtifactId,
}

pub(crate) fn effective_runtime_model_for_package_with_bundled_std(
    root: &std::path::Path,
    fol_model: fol_backend::BackendFolModel,
    has_bundled_std: bool,
) -> fol_backend::BackendFolModel {
    // The bundled std package IS the hosted substrate; its own units are
    // the layer that legally reaches hosted intrinsics like `.echo`.
    if is_bundled_std_root(root) {
        return fol_backend::BackendFolModel::Std;
    }
    match fol_model {
        fol_backend::BackendFolModel::Memo if has_bundled_std => fol_backend::BackendFolModel::Std,
        other => other,
    }
}

fn is_bundled_std_root(root: &std::path::Path) -> bool {
    fol_package::available_bundled_std_root()
        .and_then(|std_root| std_root.canonicalize().ok())
        .zip(root.canonicalize().ok())
        .map(|(std_root, root)| std_root == root)
        .unwrap_or(false)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct DeclaredArtifactCapability {
    pub root_module: String,
    pub model: fol_backend::BackendFolModel,
    pub board: Option<fol_types::TargetBoard>,
    pub browser_wasm: bool,
    pub pointer_width: u16,
}

pub(crate) struct MemberCheckScope {
    pub root: std::path::PathBuf,
    pub board: Option<fol_types::TargetBoard>,
    pub browser_wasm: bool,
    pub pointer_width: u16,
    pub target: fol_types::ResolvedTarget,
    pub c_imports: Vec<fol_package::BuildCImportAttachment>,
}

pub(crate) fn build_evaluation_inputs(
    root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<BuildEvaluationInputs> {
    let mut inputs = BuildEvaluationInputs {
        working_directory: root.display().to_string(),
        install_prefix: config
            .install_prefix_override
            .as_ref()
            .map(|path| path.display().to_string())
            .unwrap_or_else(|| root.join(".fol/install").display().to_string()),
        ..BuildEvaluationInputs::default()
    };
    if let Some(target) = &config.build_target_override {
        let target = target.trim();
        let resolved = fol_types::ResolvedTarget::resolve(target).map_err(|error| {
            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
        })?;
        // Before any output directory exists, so an unsupported target cannot
        // leave a half-built tree behind.
        resolved.ensure_buildable().map_err(|error| {
            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
        })?;
        inputs.target = Some(resolved);
    }
    if let Some(optimize) = &config.build_optimize_override {
        inputs.optimize = Some(parse_build_optimize(optimize)?);
    }
    for override_value in &config.build_option_overrides {
        let Some((key, value)) = override_value.split_once('=') else {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("invalid build option '{override_value}'; expected name=value"),
            ));
        };
        let key = key.trim();
        if key.is_empty() {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("invalid build option '{override_value}'; option name must not be empty"),
            ));
        }
        inputs.options.insert(key.to_string(), value.to_string());
    }
    Ok(inputs)
}

pub(crate) fn evaluate_package_build(
    root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<Option<fol_build::EvaluatedBuildSource>> {
    let build_path = root.join("build.fol");
    let source = match fs::read_to_string(&build_path) {
        Ok(source) => source,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!(
                    "failed to read build file '{}': {error}",
                    build_path.display()
                ),
            ));
        }
    };
    let inputs = build_evaluation_inputs(root, config)?;

    // A single command asks for the same package's build program several times
    // (capability contract, dependency queries, artifact projection). Evaluating
    // it once per ask is pure waste. The key carries the source text and the
    // inputs, so an edit or a different configuration can never be served a
    // stale result.
    let cache_key = format!("{}\u{1}{:?}\u{1}{source}", build_path.display(), inputs);
    if let Some(cached) = BUILD_EVALUATION_CACHE.with(|cache| {
        let borrow = cache.borrow();
        let (snapshots, result) = borrow.get(&cache_key)?;
        let fresh = snapshots.iter().all(|(path, expected)| {
            fs::read_to_string(path).ok().as_deref() == Some(expected.as_str())
        });
        fresh.then(|| result.clone())
    }) {
        return Ok(cached);
    }

    let evaluated = evaluate_build_source(
        &BuildEvaluationRequest {
            package_root: root.display().to_string(),
            inputs,
            operations: Vec::new(),
        },
        &build_path,
        &source,
    )
    .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?;

    let snapshots: Vec<(String, String)> = evaluated
        .as_ref()
        .map(|eval| {
            eval.evaluated
                .loaded_build_files
                .iter()
                .filter_map(|path| {
                    fs::read_to_string(path)
                        .ok()
                        .map(|body| (path.clone(), body))
                })
                .collect()
        })
        .unwrap_or_default();

    BUILD_EVALUATION_CACHE.with(|cache| {
        cache
            .borrow_mut()
            .insert(cache_key, (snapshots, evaluated.clone()));
    });
    Ok(evaluated)
}

type BuildEvaluationCacheEntry = (
    Vec<(String, String)>,
    Option<fol_build::EvaluatedBuildSource>,
);

thread_local! {
    /// Memo for [`evaluate_package_build`], keyed by build file, inputs, and
    /// source text, with sub-file content snapshots for hierarchical `build/` modules.
    static BUILD_EVALUATION_CACHE: std::cell::RefCell<
        std::collections::HashMap<String, BuildEvaluationCacheEntry>,
    > = std::cell::RefCell::new(std::collections::HashMap::new());
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct EvaluatedPackageCapabilityContract {
    artifacts: Vec<DeclaredArtifactCapability>,
    has_bundled_std: bool,
}

pub(crate) fn evaluated_program_declares_bundled_std(
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
) -> bool {
    evaluated.dependencies.iter().any(|dependency| {
        dependency.source_kind == fol_build::DependencySourceKind::Internal
            && dependency.package == "standard"
    })
}

fn evaluated_package_capability_contract(
    root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<EvaluatedPackageCapabilityContract> {
    let Some(evaluated) = evaluate_package_build(root, config)? else {
        return Ok(EvaluatedPackageCapabilityContract {
            artifacts: Vec::new(),
            has_bundled_std: false,
        });
    };

    let has_bundled_std = evaluated_program_declares_bundled_std(&evaluated.evaluated);
    let artifacts = evaluated
        .evaluated
        .artifacts
        .iter()
        .map(|artifact| DeclaredArtifactCapability {
            root_module: artifact.root_module.clone(),
            board: artifact.board,
            browser_wasm: artifact.target.execution() == fol_types::TargetExecution::BrowserWasm,
            pointer_width: artifact.target.pointer_width(),
            model: match artifact.fol_model {
                fol_package::build_artifact::BuildArtifactFolModel::Core => {
                    fol_backend::BackendFolModel::Core
                }
                fol_package::build_artifact::BuildArtifactFolModel::Memo => {
                    fol_backend::BackendFolModel::Memo
                }
            },
        })
        .collect();
    Ok(EvaluatedPackageCapabilityContract {
        artifacts,
        has_bundled_std,
    })
}

#[cfg(test)]
fn declared_artifact_capabilities_for_package_with_config(
    root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<Vec<DeclaredArtifactCapability>> {
    Ok(evaluated_package_capability_contract(root, config)?.artifacts)
}

#[cfg(test)]
fn declared_artifact_capabilities_for_package(
    root: &std::path::Path,
) -> Vec<DeclaredArtifactCapability> {
    declared_artifact_capabilities_for_package_with_config(root, &FrontendConfig::default())
        .unwrap_or_default()
}

fn distinct_declared_capability_models(
    capabilities: &[DeclaredArtifactCapability],
) -> Vec<fol_backend::BackendFolModel> {
    let mut models = capabilities
        .iter()
        .map(|capability| capability.model)
        .collect::<Vec<_>>();
    if models.is_empty() {
        models.push(fol_backend::BackendFolModel::Memo);
    }
    models.sort_by_key(|model| match model {
        fol_backend::BackendFolModel::Core => 0,
        fol_backend::BackendFolModel::Memo => 1,
        fol_backend::BackendFolModel::Std => 2,
    });
    models.dedup();
    models
}

fn public_capability_model(model: fol_backend::BackendFolModel) -> fol_backend::BackendFolModel {
    match model {
        fol_backend::BackendFolModel::Std => fol_backend::BackendFolModel::Memo,
        other => other,
    }
}

fn canonical_artifact_root(
    package_root: &Path,
    artifact_label: &str,
    root_module: &str,
) -> FrontendResult<std::path::PathBuf> {
    if root_module.trim().is_empty() {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("artifact '{artifact_label}' declares an empty root"),
        ));
    }

    let canonical_package = package_root.canonicalize().map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "failed to resolve package root '{}': {error}",
                package_root.display()
            ),
        )
    })?;
    let candidate = package_root.join(root_module);
    let canonical_candidate = candidate.canonicalize().map_err(|error| {
        let message = if error.kind() == std::io::ErrorKind::NotFound {
            format!(
                "artifact '{artifact_label}' declares root '{root_module}' but no such source file exists in package '{}'",
                package_root.display()
            )
        } else {
            format!(
                "artifact '{artifact_label}' declares root '{root_module}' but it cannot be resolved in package '{}': {error}",
                package_root.display()
            )
        };
        FrontendError::new(FrontendErrorKind::InvalidInput, message)
    })?;
    if !canonical_candidate.is_file() {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "artifact '{artifact_label}' declares root '{root_module}' but it is not a source file in package '{}'",
                package_root.display()
            ),
        ));
    }
    if !canonical_candidate.starts_with(&canonical_package) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "artifact '{artifact_label}' root '{root_module}' escapes package '{}'",
                package_root.display()
            ),
        )
        .with_note("artifact roots must remain inside their declaring package"));
    }
    Ok(canonical_candidate)
}

fn artifact_source_scope(
    package_root: &Path,
    artifact_label: &str,
    root_module: &str,
) -> FrontendResult<std::path::PathBuf> {
    canonical_artifact_root(package_root, artifact_label, root_module)?
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("artifact '{artifact_label}' root '{root_module}' has no source directory"),
            )
        })
}

fn artifact_scopes_overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn isolated_artifact_source_scope(
    package_root: &Path,
    root_module: &str,
    model: fol_backend::BackendFolModel,
    capabilities: &[DeclaredArtifactCapability],
) -> FrontendResult<(std::path::PathBuf, std::path::PathBuf)> {
    let selected_root = canonical_artifact_root(package_root, root_module, root_module)?;
    let selected_scope = selected_root
        .parent()
        .map(Path::to_path_buf)
        .ok_or_else(|| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("artifact root '{root_module}' has no source directory"),
            )
        })?;
    let selected_model = public_capability_model(model);

    for capability in capabilities {
        if capability.model == selected_model {
            continue;
        }
        let other_scope = artifact_source_scope(
            package_root,
            &capability.root_module,
            &capability.root_module,
        )?;
        if artifact_scopes_overlap(&selected_scope, &other_scope) {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "artifact root '{root_module}' cannot be compiled as {} because its source directory '{}' overlaps {} artifact root '{}'",
                    selected_model.as_str(),
                    selected_scope.display(),
                    capability.model.as_str(),
                    capability.root_module
                ),
            )
            .with_note(
                "artifacts with different fol_model values must use disjoint source directories",
            ));
        }
    }

    Ok((selected_scope, selected_root))
}

#[cfg(test)]
fn declared_capability_model_for_package(root: &std::path::Path) -> fol_backend::BackendFolModel {
    let models =
        distinct_declared_capability_models(&declared_artifact_capabilities_for_package(root));
    if models == [fol_backend::BackendFolModel::Core] {
        fol_backend::BackendFolModel::Core
    } else {
        fol_backend::BackendFolModel::Memo
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct PackageWideRuntimeContract {
    capability_model: fol_backend::BackendFolModel,
    fol_model: fol_backend::BackendFolModel,
    has_bundled_std: bool,
}

fn package_wide_runtime_contract_for_package(
    root: &std::path::Path,
    command: &str,
    config: &FrontendConfig,
) -> FrontendResult<PackageWideRuntimeContract> {
    let contract = evaluated_package_capability_contract(root, config)?;
    let models = distinct_declared_capability_models(&contract.artifacts);
    let [model] = models.as_slice() else {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "{command} cannot use one capability model for mixed-artifact package '{}'; declared models: {}",
                root.display(),
                models
                    .iter()
                    .map(|model| model.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .with_note(
            "package-wide compilation cannot collapse a core artifact into memo; use an artifact-targeted build step or split the artifacts into package members",
        ));
    };
    Ok(PackageWideRuntimeContract {
        capability_model: *model,
        fol_model: effective_runtime_model_for_package_with_bundled_std(
            root,
            *model,
            contract.has_bundled_std,
        ),
        has_bundled_std: contract.has_bundled_std,
    })
}

pub(crate) fn runtime_model_for_direct_input(
    input: &std::path::Path,
    config: &FrontendConfig,
) -> FrontendResult<fol_backend::BackendFolModel> {
    let search_root = if input.is_dir() {
        input
    } else {
        input.parent().unwrap_or(input)
    };
    let Some(package_root) = search_root
        .ancestors()
        .find(|candidate| candidate.join("build.fol").is_file())
    else {
        // Standalone direct compilation has no build graph from which to
        // derive a capability contract, so retain its explicit hosted mode.
        return Ok(fol_backend::BackendFolModel::Std);
    };

    let contract = evaluated_package_capability_contract(package_root, config)?;
    let capabilities = &contract.artifacts;
    let input_path = input.canonicalize().unwrap_or_else(|_| input.to_path_buf());
    let exact_matching = capabilities
        .iter()
        .filter(|capability| {
            let artifact_path = package_root.join(&capability.root_module);
            let artifact_path = artifact_path.canonicalize().unwrap_or(artifact_path);
            if input.is_dir() {
                artifact_path.starts_with(&input_path)
            } else {
                artifact_path == input_path
            }
        })
        .cloned()
        .collect::<Vec<_>>();
    let scope_matching = if input.is_file() && exact_matching.is_empty() {
        capabilities
            .iter()
            .filter(|capability| {
                package_root
                    .join(&capability.root_module)
                    .canonicalize()
                    .ok()
                    .and_then(|root| root.parent().map(Path::to_path_buf))
                    .map(|scope| input_path.starts_with(scope))
                    .unwrap_or(false)
            })
            .cloned()
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    let relevant = if !exact_matching.is_empty() {
        exact_matching.as_slice()
    } else if !scope_matching.is_empty() {
        scope_matching.as_slice()
    } else {
        capabilities.as_slice()
    };
    let models = distinct_declared_capability_models(relevant);
    let [model] = models.as_slice() else {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "direct input '{}' is ambiguous across mixed artifact capability models: {}",
                input.display(),
                models
                    .iter()
                    .map(|model| model.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        )
        .with_note("check or emit an exact artifact root, or use its named build step"));
    };
    Ok(effective_runtime_model_for_package_with_bundled_std(
        package_root,
        *model,
        contract.has_bundled_std,
    ))
}

/// Verify each declared artifact's `root` points at a real source file, so
/// `check` surfaces a missing entry instead of reporting a false clean and
/// deferring the failure to `build`.
fn validate_declared_artifact_roots(
    root: &std::path::Path,
    config: &FrontendConfig,
) -> FrontendResult<()> {
    let evaluated = evaluate_package_build(root, config)?;
    let Some(evaluated) = evaluated else {
        return Ok(());
    };

    for artifact in &evaluated.evaluated.artifacts {
        canonical_artifact_root(root, &artifact.name, &artifact.root_module)?;
    }
    Ok(())
}

fn summarize_capability_modes<I>(models: I) -> String
where
    I: IntoIterator<Item = fol_backend::BackendFolModel>,
{
    let mut models = models
        .into_iter()
        .map(|model| match model {
            fol_backend::BackendFolModel::Core => fol_backend::BackendFolModel::Core,
            fol_backend::BackendFolModel::Memo | fol_backend::BackendFolModel::Std => {
                fol_backend::BackendFolModel::Memo
            }
        })
        .collect::<Vec<_>>();
    models.sort_by_key(|model| match model {
        fol_backend::BackendFolModel::Core => 0,
        fol_backend::BackendFolModel::Memo => 1,
        fol_backend::BackendFolModel::Std => 2,
    });
    models.dedup();
    let rendered = models
        .into_iter()
        .map(|model| model.as_str())
        .collect::<Vec<_>>()
        .join(",");
    format!("capability_mode={rendered}")
}

fn summarize_bundled_std_presence(selections: &[FrontendArtifactExecutionSelection]) -> String {
    let with_std = selections
        .iter()
        .filter(|selection| selection.has_bundled_std)
        .count();
    format!("bundled_std={with_std}/{}", selections.len())
}

fn produced_artifact_count(result: &FrontendCommandResult) -> usize {
    result
        .artifacts
        .iter()
        .filter(|artifact| {
            !matches!(
                artifact.kind,
                FrontendArtifactKind::BuildRoot | FrontendArtifactKind::InteropEvidence
            )
        })
        .count()
}

pub fn check_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    if config.locked_fetch {
        crate::fetch_workspace_with_config(workspace, config)?;
    }
    crate::fetch::sync_local_dependencies_with_config(workspace, config)?;
    let progress = crate::progress::BuildProgress::start(
        config.output.mode,
        workspace.members.len().saturating_mul(5),
        "workspace",
    );
    let mut proofs = crate::proof::ProofSummary::default();
    crate::progress::with_active_progress(progress.handle(), || -> FrontendResult<()> {
        for member in &workspace.members {
            let (fol_model, scopes) = member_check_scopes(Some(workspace), &member.root, config)?;
            for source_scope in scopes {
                let (_, summary) = compile_member_source_scope_with_proofs(
                    workspace,
                    config,
                    &member.root,
                    &source_scope.root,
                    fol_model,
                    source_scope.board,
                    source_scope.browser_wasm,
                    source_scope.pointer_width,
                    Some(&source_scope.target),
                    Some(&source_scope.c_imports),
                )?;
                proofs.absorb(summary);
            }
        }
        Ok(())
    })?;
    let timing = progress.finish();

    let mut result = FrontendCommandResult::new(
        "check",
        format!(
            "checked {} workspace package(s){}",
            workspace.members.len(),
            proofs.render()
        ),
    )
    .with_timing(timing);
    for member in &workspace.members {
        result.artifacts.push(FrontendArtifactSummary::new(
            FrontendArtifactKind::PackageRoot,
            member
                .root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("package"),
            Some(member.root.clone()),
        ));
    }
    Ok(result)
}

/// The capability model and source scopes `check` compiles a member under:
/// each declared artifact's scope, or the member root when it declares none.
pub(crate) fn member_check_scopes(
    workspace: Option<&FrontendWorkspace>,
    member_root: &Path,
    config: &FrontendConfig,
) -> FrontendResult<(fol_backend::BackendFolModel, Vec<MemberCheckScope>)> {
    // A declared entry root that names no file is a build-blocking error
    // that check should surface, not defer.
    validate_declared_artifact_roots(member_root, config)?;
    // Check under the member's declared capability model so core/memo
    // legality surfaces at check time, not first at build time.
    let contract = package_wide_runtime_contract_for_package(member_root, "check", config)?;
    let declared = evaluated_package_capability_contract(member_root, config)?;
    // Check each declared artifact under the same source scope build uses,
    // so namespaces agree between `check` and `build`.
    if declared.artifacts.is_empty() {
        let target = config.backend_machine_target().map_err(|error| {
            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
        })?;
        return Ok((
            contract.fol_model,
            vec![MemberCheckScope {
                root: member_root.to_path_buf(),
                board: None,
                browser_wasm: false,
                pointer_width: target.pointer_width(),
                target,
                c_imports: Vec::new(),
            }],
        ));
    }
    let mut evaluated = evaluate_package_build(member_root, config)?;
    if let (Some(ws), Some(eval)) = (workspace, evaluated.as_mut()) {
        resolve_artifact_dependency_c_imports(ws, config, member_root, eval)?;
    }
    let evaluated_artifacts = evaluated
        .as_ref()
        .map(|source| source.evaluated.artifacts.as_slice())
        .unwrap_or(&[]);
    let mut scopes = Vec::new();
    for (index, artifact) in declared.artifacts.iter().enumerate() {
        let (source_scope, _) = isolated_artifact_source_scope(
            member_root,
            &artifact.root_module,
            contract.fol_model,
            &declared.artifacts,
        )?;
        let (target, c_imports) = match evaluated_artifacts.get(index) {
            Some(eval_art) => (eval_art.target.clone(), eval_art.c_imports.clone()),
            None => (
                config.backend_machine_target().map_err(|error| {
                    FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                })?,
                Vec::new(),
            ),
        };
        scopes.push(MemberCheckScope {
            root: source_scope,
            board: artifact.board,
            browser_wasm: artifact.browser_wasm,
            pointer_width: artifact.pointer_width,
            target,
            c_imports,
        });
    }
    Ok((contract.fol_model, scopes))
}

pub fn check_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    check_workspace_with_config(workspace, &FrontendConfig::default())
}

pub fn build_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    build_workspace_for_profile_with_config(workspace, config, FrontendProfile::Debug)
}

pub fn build_workspace_for_profile_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    profile: FrontendProfile,
) -> FrontendResult<FrontendCommandResult> {
    let optimize = optimize_for_profile(config, profile)?;
    let selections = workspace
        .members
        .iter()
        .map(|member| {
            let contract =
                package_wide_runtime_contract_for_package(&member.root, "build", config)?;
            Ok(FrontendArtifactExecutionSelection {
                package_root: member.root.clone(),
                label: member
                    .root
                    .file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("package")
                    .to_string(),
                root_module: None,
                artifact_capabilities: Vec::new(),
                capability_model: contract.capability_model,
                fol_model: contract.fol_model,
                has_bundled_std: contract.has_bundled_std,
                target: config.backend_machine_target().map_err(|error| {
                    FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                })?,
                optimize,
                c_imports: Vec::new(),
                graph_binding: None,
                linked: Vec::new(),
            })
        })
        .collect::<FrontendResult<Vec<_>>>()?;
    build_selected_artifacts_for_profile_with_config(workspace, config, profile, &selections, true)
}

fn parse_build_optimize(raw: &str) -> FrontendResult<fol_package::BuildOptimizeMode> {
    let optimize = raw.trim();
    fol_package::BuildOptimizeMode::parse(optimize).ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "invalid build optimize mode '{optimize}'; expected debug, release-safe, release-fast, or release-small"
            ),
        )
    })
}

fn optimize_for_profile(
    config: &FrontendConfig,
    profile: FrontendProfile,
) -> FrontendResult<fol_package::BuildOptimizeMode> {
    match config.build_optimize_override.as_deref() {
        Some(optimize) => parse_build_optimize(optimize),
        None => Ok(match profile {
            FrontendProfile::Debug => fol_package::BuildOptimizeMode::Debug,
            FrontendProfile::Release => fol_package::BuildOptimizeMode::ReleaseSafe,
        }),
    }
}

pub(crate) fn build_selected_artifacts_for_profile_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    profile: FrontendProfile,
    selections: &[FrontendArtifactExecutionSelection],
    install_source_directories: bool,
) -> FrontendResult<FrontendCommandResult> {
    build_selected_artifacts_inner(
        workspace,
        config,
        profile,
        selections,
        install_source_directories,
        false,
    )
    .map(|(result, _, _)| result)
}

/// The selections with the artifacts they link before them, each once.
fn with_linked_artifacts(
    selections: &[FrontendArtifactExecutionSelection],
) -> Vec<&FrontendArtifactExecutionSelection> {
    let mut ordered: Vec<&FrontendArtifactExecutionSelection> = Vec::new();
    for selection in selections
        .iter()
        .flat_map(|selection| selection.linked.iter().chain([selection]))
    {
        let key = selection.artifact_key();
        if key.is_none() || ordered.iter().all(|other| other.artifact_key() != key) {
            ordered.push(selection);
        }
    }
    ordered
}

fn build_selected_artifacts_inner(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    profile: FrontendProfile,
    selections: &[FrontendArtifactExecutionSelection],
    install_source_directories: bool,
    allow_proof_only: bool,
) -> FrontendResult<(FrontendCommandResult, crate::proof::ProofSummary, usize)> {
    let profile = effective_output_profile(profile, selections)?;
    if config.locked_fetch {
        crate::fetch_workspace_with_config(workspace, config)?;
    }
    crate::fetch::sync_local_dependencies_with_config(workspace, config)?;
    let source_installs = if install_source_directories {
        source_install::plan(workspace, selections, config)?
    } else {
        Vec::new()
    };
    let mut result = FrontendCommandResult::new("build", "built 0 workspace package(s)");
    let mut proofs = crate::proof::ProofSummary::default();
    let mut proof_only_count = 0usize;
    let output_root = profile_build_root(workspace, profile);
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::BuildRoot,
        format!("{:?}", profile).to_lowercase(),
        Some(output_root.clone()),
    ));

    let total_steps: usize = selections
        .iter()
        .map(|s| 8 + usize::from(!s.c_imports.is_empty()))
        .sum::<usize>()
        + usize::from(!source_installs.is_empty());
    let initial_subject = selections
        .first()
        .map(|s| s.label.as_str())
        .unwrap_or("workspace");
    let progress =
        crate::progress::BuildProgress::start(config.output.mode, total_steps, initial_subject);

    crate::progress::with_active_progress(progress.handle(), || -> FrontendResult<()> {
        let mut materialized_generated_installs = std::collections::BTreeSet::new();
        let mut produced = std::collections::BTreeMap::new();
        for selection in with_linked_artifacts(selections) {
            let (lowered, summary) = compile_member_workspace_targeted_with_proofs(
                workspace,
                config,
                selection,
                allow_proof_only,
            )?;
            let selection_has_proofs = summary.has_proofs;
            proofs.absorb(summary);
            if allow_proof_only
                && (config.proof_only
                    || (lowered.entry_candidates().is_empty()
                        && selection.requires_entry_point()
                        && selection_has_proofs))
            {
                proof_only_count += 1;
                continue;
            }
            if lowered.entry_candidates().is_empty() && selection.requires_entry_point() {
                continue;
            }
            // The artifact target, after section 4.4 precedence. Checked here rather
            // than during evaluation so that `check` still typechecks a package
            // naming a target it cannot build, and before interop preparation or
            // emission so nothing is created for a target that will be refused.
            selection.target.ensure_buildable().map_err(|error| {
                FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
            })?;
            let resolved_imports = check_c_import_providers(workspace, config, selection)?;
            if selection.target.execution() != fol_types::TargetExecution::Hosted {
                fol_backend::preflight::ensure_target_toolchain_available(&selection.target)
                    .map_err(|error| {
                        FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                    })?;
            }

            if !selection.c_imports.is_empty() {
                crate::progress::report_stage(
                    crate::progress::StageKind::Bind,
                    selection.label.clone(),
                    Some(format!("{} C import(s)", selection.c_imports.len())),
                    true,
                );
            }
            let prepared_interop = crate::interop::prepare_h7_interop_for_selection(
                selection,
                config,
                &output_root,
                &resolved_imports,
            )?;
            let interop_reports = prepared_interop
                .as_ref()
                .map(|prepared| prepared.reports.clone())
                .unwrap_or_default();
            let mut selected_backend_config = backend_config(
                config,
                selection.fol_model,
                selection.target.clone(),
                selection.optimize,
            );
            if let Some(prepared) = prepared_interop {
                selected_backend_config.linked_imports = Some(prepared.linked_imports);
                selected_backend_config.auxiliary_rust_plan = Some(prepared.backend_plan);
            }
            selected_backend_config.sanitizers = requested_sanitizers(config)?;
            // The plan reaches the backend whole, rather than as the three fields
            // `backend_config` copies out of it.
            let resolved_plan = selection.resolved_plan();
            announce_selected_artifact(config, selection, resolved_plan.as_ref());
            selected_backend_config.artifact_plan = resolved_plan;
            // Resolve and validate the native link plan before anything is built:
            // a wrong-target archive must fail here, not inside `ld`.
            if let Some(binding) = &selection.graph_binding {
                let mut link_plan =
                    fol_package::resolve_link_plan(&binding.graph, binding.artifact_id, &[])
                        .map_err(|error| {
                            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                        })?;
                for atom in &mut link_plan.atoms {
                    let fol_package::LinkAtomOrigin::LocalArtifact { artifact } = &atom.origin
                    else {
                        continue;
                    };
                    let built = selection
                        .linked
                        .iter()
                        .find(|linked| linked.label == *artifact)
                        .and_then(|linked| produced.get(&linked.artifact_key()?));
                    if let Some(path) = built {
                        atom.path = Some(String::clone(path));
                    }
                }
                // Every error is reported, each under its own code: the first one is
                // rarely the only one, and fixing them one run at a time is slow.
                let errors = link_plan.validate();
                if !errors.is_empty() {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "native link plan for '{}' is invalid ({} error(s))",
                            link_plan.artifact,
                            errors.len()
                        ),
                    )
                    .with_diagnostics(&errors));
                }
                // Declared metadata agrees by now; whether each file *is* what the
                // graph says needs the file itself.
                let errors = link_plan.validate_native_inputs();
                if !errors.is_empty() {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "{} native link input(s) of '{}' are not what they claim",
                            errors.len(),
                            link_plan.artifact
                        ),
                    )
                    .with_diagnostics(&errors));
                }
                selected_backend_config.native_link_plan = Some(link_plan);

                // The artifact's declared C surface. Absent unless the build
                // program named an export allowlist: a library is not a C surface
                // until something says what crosses.
                if let Some(artifact) = binding.graph.artifacts().get(binding.artifact_id.index()) {
                    if !artifact.abi_exports.is_empty() {
                        let (major, minor) = artifact.abi_version.unwrap_or((0, 0));
                        selected_backend_config.abi_exports =
                            Some(fol_backend::AbiExportRequestSet {
                                major,
                                minor,
                                exports: artifact
                                    .abi_exports
                                    .iter()
                                    .map(|export| fol_lower::abi::AbiExportRequest {
                                        routine: export.routine.clone(),
                                        symbol: export.symbol.clone(),
                                        // An unrecognized role is left as `None` here
                                        // and reported by the projection, which owns
                                        // every reason an export can be refused.
                                        handle: export.handle.as_ref().map(|domain| {
                                            fol_lower::abi::AbiExportHandle {
                                                domain: domain.clone(),
                                                role: export
                                                    .handle_role
                                                    .as_deref()
                                                    .and_then(
                                                        fol_lower::abi::AbiExportHandleRole::from_keyword,
                                                    )
                                                    .unwrap_or(
                                                        fol_lower::abi::AbiExportHandleRole::Produces,
                                                    ),
                                                destroy: export.destroy.clone(),
                                            }
                                        }),
                                    })
                                    .collect(),
                            });
                    }
                }
            }
            let backend_session = fol_backend::BackendSession::new(lowered);
            // Compilation runs as a declared graph action rather than beside the
            // graph. The action owns its position in the order, its declared
            // output, and the materializer's missing-output rule, so a compile that
            // reports success without producing its binary is an error. The backend
            // supplies only the `how`: `fol-build` cannot call it without inverting
            // the crate layering.
            let artifact = run_compile_action(
                &selection.label,
                &backend_session,
                &selected_backend_config,
                &output_root,
            )?;
            if let fol_backend::BackendArtifact::FirmwareImage {
                crate_root,
                image_path,
                link_map_path,
                board,
            } = artifact
            {
                if Path::new(&crate_root).is_dir() {
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        format!("{}-crate", selection.label),
                        Some(std::path::PathBuf::from(crate_root)),
                    ));
                }
                let label = format!("{}@{}", selection.label, board.as_str());
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::FirmwareImage,
                    label.clone(),
                    Some(std::path::PathBuf::from(image_path)),
                ));
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::LinkMap,
                    label,
                    Some(std::path::PathBuf::from(link_map_path)),
                ));
                continue;
            }
            if let fol_backend::BackendArtifact::BrowserModule {
                crate_root,
                module_path,
                abi_path,
            } = artifact
            {
                if Path::new(&crate_root).is_dir() {
                    result.artifacts.push(FrontendArtifactSummary::new(
                        FrontendArtifactKind::EmittedRust,
                        format!("{}-crate", selection.label),
                        Some(crate_root.into()),
                    ));
                }
                for (kind, path) in [
                    (FrontendArtifactKind::WasmModule, module_path),
                    (FrontendArtifactKind::WasmAbi, abi_path),
                ] {
                    result.artifacts.push(FrontendArtifactSummary::new(
                        kind,
                        selection.label.clone(),
                        Some(path.into()),
                    ));
                }
                continue;
            }
            let fol_backend::BackendArtifact::CompiledBinary {
                crate_root,
                binary_path,
            } = artifact
            else {
                return Err(FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    "build command expected a compiled backend artifact",
                ));
            };
            if let Some(key) = selection.artifact_key() {
                produced.insert(key, binary_path.clone());
            }
            let crate_root = std::path::PathBuf::from(crate_root);
            if crate_root.exists() {
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::EmittedRust,
                    format!("{}-crate", selection.label),
                    Some(crate_root),
                ));
            }
            // Report the product's real role. Everything used to be `Binary`, so a
            // static library and an executable were indistinguishable to any
            // consumer of the frontend summary or its JSON.
            result.artifacts.push(FrontendArtifactSummary::new(
                frontend_role_for_product(selected_backend_config.product_kind()),
                selection.label.clone(),
                Some(std::path::PathBuf::from(binary_path.clone())),
            ));
            // The C surface's own roles: header, manifest, and symbol allowlist,
            // all rendered from one resolved surface so they cannot disagree.
            if let Some(request) = &selected_backend_config.abi_exports {
                let surface = fol_backend::abi::surface::resolve_surface(
                    &backend_session,
                    &selection.label,
                    request.major,
                    request.minor,
                    &request.exports,
                    selection.target.clone(),
                )
                .map_err(|error| {
                    FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
                })?;
                let mut native_inputs = Vec::new();
                if let Some(link_plan) = &selected_backend_config.native_link_plan {
                    for atom in &link_plan.atoms {
                        native_inputs.push(atom.path.clone().unwrap_or_else(|| atom.name.clone()));
                    }
                }
                if let Some(binding) = &selection.graph_binding {
                    if let Some(artifact) = binding.graph.artifact(binding.artifact_id) {
                        for asm_source in &artifact.asm_sources {
                            if !native_inputs.contains(asm_source) {
                                native_inputs.push(asm_source.clone());
                            }
                        }
                    }
                }
                let outputs = fol_backend::abi::render_surface_outputs(
                    &surface,
                    fol_abi::BuildProvenance {
                        compiler: env!("CARGO_PKG_VERSION").to_string(),
                        runtime: "fol-runtime".to_string(),
                        profile: format!("{:?}", selection.optimize),
                        native_inputs,
                    },
                );

                let install_prefix = std::path::PathBuf::from(
                    &config
                        .install_prefix_override
                        .as_ref()
                        .map(|path| path.display().to_string())
                        .unwrap_or_else(|| {
                            selection
                                .package_root
                                .join(".fol/install")
                                .display()
                                .to_string()
                        }),
                );
                for (role, relative, contents) in [
                    (
                        FrontendArtifactKind::CHeader,
                        format!("include/{}.h", selection.label),
                        outputs.header.clone(),
                    ),
                    (
                        FrontendArtifactKind::AbiManifest,
                        format!("share/fol/abi/{}.folabi.json", selection.label),
                        outputs.manifest.clone(),
                    ),
                    (
                        FrontendArtifactKind::SymbolAllowlist,
                        format!("share/fol/abi/{}.symbols", selection.label),
                        outputs.symbol_allowlist.clone(),
                    ),
                ] {
                    let destination = install_prefix.join(&relative);
                    if let Some(parent) = destination.parent() {
                        std::fs::create_dir_all(parent).map_err(|error| {
                            FrontendError::new(
                                FrontendErrorKind::CommandFailed,
                                format!("could not create '{}': {error}", parent.display()),
                            )
                        })?;
                    }
                    std::fs::write(&destination, contents).map_err(|error| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!("could not write '{}': {error}", destination.display()),
                        )
                    })?;
                    result.artifacts.push(FrontendArtifactSummary::new(
                        role,
                        relative,
                        Some(destination),
                    ));
                }
            }

            if let Some(binding) = &selection.graph_binding {
                let install_prefix = config
                    .install_prefix_override
                    .clone()
                    .unwrap_or_else(|| selection.package_root.join(".fol/install"));
                for install in binding.graph.installs() {
                    match &install.target {
                        Some(fol_package::BuildInstallTarget::Artifact(artifact_id))
                            if *artifact_id == binding.artifact_id =>
                        {
                            crate::progress::report_stage(
                                crate::progress::StageKind::Install,
                                install.name.clone(),
                                None,
                                false,
                            );
                            let destination =
                                std::path::PathBuf::from(&install.projected_destination);
                            if let Some(parent) = destination.parent() {
                                std::fs::create_dir_all(parent).map_err(|error| {
                                    FrontendError::new(
                                        FrontendErrorKind::CommandFailed,
                                        format!(
                                            "install step '{}' could not create '{}': {error}",
                                            install.name,
                                            parent.display()
                                        ),
                                    )
                                })?;
                            }
                            std::fs::copy(&binary_path, &destination).map_err(|error| {
                                FrontendError::new(
                                    FrontendErrorKind::CommandFailed,
                                    format!(
                                        "install step '{}' could not copy the binary to '{}': {error}",
                                        install.name,
                                        destination.display()
                                    ),
                                )
                            })?;
                            result.artifacts.push(FrontendArtifactSummary::new(
                                FrontendArtifactKind::Installed,
                                install.name.clone(),
                                Some(destination),
                            ));
                        }
                        Some(fol_package::BuildInstallTarget::GeneratedFile(generated_id)) => {
                            let dedup_key = (
                                selection.package_root.clone(),
                                install.projected_destination.clone(),
                            );
                            if !materialized_generated_installs.insert(dedup_key) {
                                continue;
                            }
                            let Some(generated) =
                                binding.graph.generated_files().get(generated_id.index())
                            else {
                                continue;
                            };
                            if let Some(destination) = materialize_generated_file_install(
                                workspace,
                                config,
                                &selection.package_root,
                                &install_prefix,
                                install,
                                generated,
                            )? {
                                result.artifacts.push(FrontendArtifactSummary::new(
                                    FrontendArtifactKind::Installed,
                                    install.name.clone(),
                                    Some(destination),
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            for report in interop_reports {
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::InteropEvidence,
                    report.summary(),
                    None,
                ));
            }
        }

        if !source_installs.is_empty() {
            crate::progress::report_stage(
                crate::progress::StageKind::Install,
                format!("{} source tree(s)", source_installs.len()),
                None,
                true,
            );
        }
        for install in source_installs {
            install.publish()?;
            result.artifacts.push(FrontendArtifactSummary::new(
                FrontendArtifactKind::Installed,
                install.name,
                Some(install.destination),
            ));
        }
        Ok(())
    })?;

    let timing = progress.finish();
    result = result.with_timing(timing);

    if result.artifacts.is_empty() && proof_only_count == 0 {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "build command did not find any runnable workspace packages",
        ));
    }

    let binary_count = result
        .artifacts
        .iter()
        .filter(|artifact| {
            matches!(
                artifact.kind,
                FrontendArtifactKind::Binary | FrontendArtifactKind::FirmwareImage
            )
        })
        .count();
    let output_count = produced_artifact_count(&result);
    let summary_install_prefix = config
        .install_prefix_override
        .as_ref()
        .unwrap_or(&workspace.install_prefix);
    result.summary = format!(
        "built {binary_count} workspace package(s) into {} ({}, {}, install_prefix={}, outputs={output_count})",
        output_root.display(),
        summarize_capability_modes(selections.iter().map(|selection| selection.capability_model)),
        summarize_bundled_std_presence(selections),
        summary_install_prefix.display()
    );
    Ok((result, proofs, proof_only_count))
}

pub fn build_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    build_workspace_with_config(workspace, &FrontendConfig::default())
}

pub fn profile_build_root(
    workspace: &FrontendWorkspace,
    profile: FrontendProfile,
) -> std::path::PathBuf {
    workspace.build_root.join(match profile {
        FrontendProfile::Debug => "debug",
        FrontendProfile::Release => "release",
    })
}

pub fn run_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    run_workspace_with_args_and_config(workspace, config, &[])
}

pub fn run_workspace_with_args_and_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    args: &[String],
) -> FrontendResult<FrontendCommandResult> {
    ensure_host_runnable_target(config, "run")?;
    let runtime_contracts = workspace
        .members
        .iter()
        .map(|member| package_wide_runtime_contract_for_package(&member.root, "run", config))
        .collect::<FrontendResult<Vec<_>>>()?;
    let built = build_workspace_with_config(workspace, config)?;
    let binaries = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::Binary)
        .collect::<Vec<_>>();
    let interop_evidence = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::InteropEvidence)
        .cloned()
        .collect::<Vec<_>>();
    if binaries.len() != 1 {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "run command requires exactly one runnable workspace package, found {}",
                binaries.len()
            ),
        ));
    }

    let binary = binaries[0].path.as_ref().cloned().ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::Internal,
            "build result is missing a binary path",
        )
    })?;
    crate::process::run_child(&binary, args, config.output.mode == crate::OutputMode::Json)?;

    let mut result = FrontendCommandResult::new(
        "run",
        format!(
            "ran {} ({}, bundled_std={}/{})",
            binary.display(),
            summarize_capability_modes(
                runtime_contracts
                    .iter()
                    .map(|contract| contract.capability_model)
            ),
            runtime_contracts
                .iter()
                .filter(|contract| contract.has_bundled_std)
                .count(),
            runtime_contracts.len()
        ),
    );
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::Binary,
        "binary",
        Some(binary),
    ));
    result.artifacts.extend(interop_evidence);
    Ok(result)
}

pub(crate) fn run_selected_artifact_with_args_and_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    profile: FrontendProfile,
    selection: &FrontendArtifactExecutionSelection,
    args: &[String],
) -> FrontendResult<FrontendCommandResult> {
    ensure_resolved_target_runs_on_host(&selection.target, "run")?;
    let built = build_selected_artifacts_for_profile_with_config(
        workspace,
        config,
        profile,
        std::slice::from_ref(selection),
        false,
    )?;
    let binaries = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::Binary)
        .collect::<Vec<_>>();
    let interop_evidence = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::InteropEvidence)
        .cloned()
        .collect::<Vec<_>>();
    if binaries.len() != 1 {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "run command requires exactly one runnable selected artifact, found {}",
                binaries.len()
            ),
        ));
    }

    let binary = binaries[0].path.as_ref().cloned().ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::Internal,
            "build result is missing a binary path",
        )
    })?;
    crate::process::run_child(&binary, args, config.output.mode == crate::OutputMode::Json)?;

    let mut result = FrontendCommandResult::new(
        "run",
        format!(
            "ran {} ({}, bundled_std={})",
            binary.display(),
            summarize_capability_modes([selection.capability_model]),
            if selection.has_bundled_std {
                "1/1"
            } else {
                "0/1"
            }
        ),
    );
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::Binary,
        selection.label.clone(),
        Some(binary),
    ));
    result.artifacts.extend(interop_evidence);
    Ok(result)
}

pub fn run_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    run_workspace_with_config(workspace, &FrontendConfig::default())
}

pub fn test_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    if config.locked_fetch {
        crate::fetch_workspace_with_config(workspace, config)?;
    }
    test_workspace_selected_with_config(workspace, config, None)
}

pub(crate) fn test_selected_artifacts_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    profile: FrontendProfile,
    selections: &[FrontendArtifactExecutionSelection],
) -> FrontendResult<FrontendCommandResult> {
    if !config.proof_only {
        for selection in selections {
            ensure_resolved_target_runs_on_host(&selection.target, "test")?;
        }
    }
    let (built, proofs, proof_only_count) =
        build_selected_artifacts_inner(workspace, config, profile, selections, false, true)?;
    let binaries = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::Binary)
        .collect::<Vec<_>>();
    let interop_evidence = built
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == FrontendArtifactKind::InteropEvidence)
        .cloned()
        .collect::<Vec<_>>();
    let tested_count = binaries.len() + proof_only_count;
    if tested_count == 0 {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "test command did not find any runnable selected artifacts",
        ));
    }

    let test_timing = if binaries.is_empty() {
        built.timing
    } else {
        let test_progress =
            crate::progress::BuildProgress::start(config.output.mode, binaries.len(), "tests");
        for binary in &binaries {
            let path = binary.path.as_ref().ok_or_else(|| {
                FrontendError::new(
                    FrontendErrorKind::Internal,
                    "build result is missing a binary path",
                )
            })?;
            test_progress.set_stage(
                crate::progress::StageKind::Test,
                binary.label.clone(),
                None,
                true,
            );
            let status = std::process::Command::new(path).status().map_err(|error| {
                FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
            })?;
            if !status.success() {
                let _ = test_progress.finish();
                return Err(crate::process::artifact_status_error("test", path, status));
            }
        }
        Some(test_progress.finish())
    };

    let mut result = FrontendCommandResult::new(
        "test",
        format!(
            "tested {tested_count} workspace artifact(s) ({}, {}){}",
            summarize_capability_modes(
                selections
                    .iter()
                    .map(|selection| selection.capability_model)
            ),
            summarize_bundled_std_presence(selections),
            proofs.render()
        ),
    );
    if let Some(timing) = test_timing {
        result = result.with_timing(timing);
    }
    for binary in binaries {
        result.artifacts.push(FrontendArtifactSummary::new(
            FrontendArtifactKind::Binary,
            binary.label.clone(),
            binary.path.clone(),
        ));
    }
    result.artifacts.extend(interop_evidence);
    Ok(result)
}

pub fn test_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    test_workspace_with_config(workspace, &FrontendConfig::default())
}

pub fn test_package_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_name: &str,
) -> FrontendResult<FrontendCommandResult> {
    test_workspace_selected_with_config(workspace, config, Some(package_name))
}

pub fn test_package(
    workspace: &FrontendWorkspace,
    package_name: &str,
) -> FrontendResult<FrontendCommandResult> {
    test_package_with_config(workspace, &FrontendConfig::default(), package_name)
}

pub fn emit_rust_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    crate::fetch::sync_local_dependencies_with_config(workspace, config)?;
    let output_root = workspace.build_root.join("emit").join("rust");
    let mut result = FrontendCommandResult::new("emit rust", "emitted 0 Rust crate(s)");
    let mut emitted = 0usize;
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::BuildRoot,
        "emit-rust-root",
        Some(output_root.clone()),
    ));

    let profile = config.profile_override.unwrap_or(FrontendProfile::Release);
    let selections =
        crate::build_route::resolve_workspace_build_selections(workspace, config, profile)?;

    let total_items = if selections.is_empty() {
        workspace.members.len()
    } else {
        selections.len()
    };
    let progress = crate::progress::BuildProgress::start(
        config.output.mode,
        total_items.saturating_mul(6),
        "rust",
    );
    crate::progress::with_active_progress(progress.handle(), || -> FrontendResult<()> {
        if !selections.is_empty() {
            for selection in &selections {
                let lowered = compile_member_workspace_targeted(workspace, config, selection)?;
                if lowered.entry_candidates().is_empty() && selection.requires_entry_point() {
                    continue;
                }
                crate::progress::report_stage(
                    crate::progress::StageKind::Emit,
                    selection.label.as_str(),
                    Some("rust".to_string()),
                    true,
                );
                let mut selected_backend_config = backend_config(
                    config,
                    selection.fol_model,
                    selection.target.clone(),
                    selection.optimize,
                );
                selected_backend_config.mode = fol_backend::BackendMode::EmitSource;
                selected_backend_config.keep_build_dir = true;
                selected_backend_config.artifact_plan = selection.resolved_plan();
                if let Some(binding) = &selection.graph_binding {
                    if let Some(artifact) =
                        binding.graph.artifacts().get(binding.artifact_id.index())
                    {
                        if !artifact.abi_exports.is_empty() {
                            let (major, minor) = artifact.abi_version.unwrap_or((0, 0));
                            selected_backend_config.abi_exports =
                                Some(fol_backend::AbiExportRequestSet {
                                    major,
                                    minor,
                                    exports: artifact
                                        .abi_exports
                                        .iter()
                                        .map(|export| fol_lower::abi::AbiExportRequest {
                                            routine: export.routine.clone(),
                                            symbol: export.symbol.clone(),
                                            handle: export.handle.as_ref().map(|domain| {
                                                fol_lower::abi::AbiExportHandle {
                                                    domain: domain.clone(),
                                                    role: export
                                                        .handle_role
                                                        .as_deref()
                                                        .and_then(
                                                            fol_lower::abi::AbiExportHandleRole::from_keyword,
                                                        )
                                                        .unwrap_or(
                                                            fol_lower::abi::AbiExportHandleRole::Produces,
                                                        ),
                                                    destroy: export.destroy.clone(),
                                                }
                                            }),
                                        })
                                        .collect(),
                                });
                        }
                    }
                }
                let backend_session = fol_backend::BackendSession::new(lowered);
                let artifact = fol_backend::emit_backend_artifact(
                    &backend_session,
                    &selected_backend_config,
                    &output_root,
                )
                .map_err(|error| {
                    FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
                })?;
                let fol_backend::BackendArtifact::RustSourceCrate { root, .. } = artifact else {
                    return Err(FrontendError::new(
                        FrontendErrorKind::Internal,
                        "emit rust expected a backend source artifact",
                    ));
                };
                emitted += 1;
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::EmittedRust,
                    selection.label.as_str(),
                    Some(std::path::PathBuf::from(root)),
                ));
            }
            return Ok(());
        }

        for member in &workspace.members {
            let label = member
                .root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("package");
            let contract =
                package_wide_runtime_contract_for_package(&member.root, "emit rust", config)?;
            let fol_model = contract.fol_model;
            let lowered =
                compile_member_workspace_for_model(workspace, config, &member.root, fol_model)?;
            crate::progress::report_stage(
                crate::progress::StageKind::Emit,
                label,
                Some("rust".to_string()),
                true,
            );
            let backend_session = fol_backend::BackendSession::new(lowered);
            let artifact = fol_backend::emit_backend_artifact(
                &backend_session,
                &fol_backend::BackendConfig {
                    mode: fol_backend::BackendMode::EmitSource,
                    keep_build_dir: true,
                    ..backend_config(
                        config,
                        fol_model,
                        config.backend_machine_target().map_err(|error| {
                            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                        })?,
                        fol_package::BuildOptimizeMode::ReleaseSafe,
                    )
                },
                &output_root,
            )
            .map_err(|error| {
                FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string())
            })?;
            let fol_backend::BackendArtifact::RustSourceCrate { root, .. } = artifact else {
                return Err(FrontendError::new(
                    FrontendErrorKind::Internal,
                    "emit rust expected a backend source artifact",
                ));
            };
            emitted += 1;
            result.artifacts.push(FrontendArtifactSummary::new(
                FrontendArtifactKind::EmittedRust,
                label,
                Some(std::path::PathBuf::from(root)),
            ));
        }
        Ok(())
    })?;
    let timing = progress.finish();

    result.summary = format!(
        "emitted {emitted} Rust crate(s) into {}",
        output_root.display()
    );
    Ok(result.with_timing(timing))
}

pub fn emit_rust(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    emit_rust_with_config(workspace, &FrontendConfig::default())
}

pub fn emit_lowered_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    crate::fetch::sync_local_dependencies_with_config(workspace, config)?;
    let output_root = workspace.build_root.join("emit").join("lowered");
    fs::create_dir_all(&output_root).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "failed to create lowered emit root '{}': {error}",
                output_root.display()
            ),
        )
    })?;

    let mut result = FrontendCommandResult::new("emit lowered", "emitted 0 lowered snapshot(s)");
    let mut emitted = 0usize;
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::BuildRoot,
        "emit-lowered-root",
        Some(output_root.clone()),
    ));

    let profile = config.profile_override.unwrap_or(FrontendProfile::Debug);
    let selections =
        crate::build_route::resolve_workspace_build_selections(workspace, config, profile)?;

    let total_items = if selections.is_empty() {
        workspace.members.len()
    } else {
        selections.len()
    };
    let progress = crate::progress::BuildProgress::start(
        config.output.mode,
        total_items.saturating_mul(6),
        "lowered",
    );
    crate::progress::with_active_progress(progress.handle(), || -> FrontendResult<()> {
        if !selections.is_empty() {
            for selection in &selections {
                let lowered = compile_member_workspace_targeted(workspace, config, selection)?;
                crate::progress::report_stage(
                    crate::progress::StageKind::Emit,
                    selection.label.as_str(),
                    Some("lowered".to_string()),
                    true,
                );
                let rendered = fol_lower::render_lowered_workspace(&lowered);
                let snapshot_path = output_root.join(format!("{}.lowered.txt", selection.label));
                fs::write(&snapshot_path, rendered).map_err(|error| {
                    FrontendError::new(
                        FrontendErrorKind::CommandFailed,
                        format!(
                            "failed to write lowered snapshot '{}': {error}",
                            snapshot_path.display()
                        ),
                    )
                })?;
                emitted += 1;
                result.artifacts.push(FrontendArtifactSummary::new(
                    FrontendArtifactKind::LoweredSnapshot,
                    selection.label.as_str(),
                    Some(snapshot_path),
                ));
            }
            return Ok(());
        }

        for member in &workspace.members {
            let label = member
                .root
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("package");
            let contract =
                package_wide_runtime_contract_for_package(&member.root, "emit lowered", config)?;
            let fol_model = contract.fol_model;
            let lowered =
                compile_member_workspace_for_model(workspace, config, &member.root, fol_model)?;
            crate::progress::report_stage(
                crate::progress::StageKind::Emit,
                label,
                Some("lowered".to_string()),
                true,
            );
            let rendered = fol_lower::render_lowered_workspace(&lowered);
            let snapshot_path = output_root.join(format!("{label}.lowered.txt"));
            fs::write(&snapshot_path, rendered).map_err(|error| {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!(
                        "failed to write lowered snapshot '{}': {error}",
                        snapshot_path.display()
                    ),
                )
            })?;
            emitted += 1;
            result.artifacts.push(FrontendArtifactSummary::new(
                FrontendArtifactKind::LoweredSnapshot,
                label,
                Some(snapshot_path),
            ));
        }
        Ok(())
    })?;
    let timing = progress.finish();

    result.summary = format!(
        "emitted {emitted} lowered snapshot(s) into {}",
        output_root.display()
    );
    Ok(result.with_timing(timing))
}

pub fn emit_lowered(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    emit_lowered_with_config(workspace, &FrontendConfig::default())
}

pub fn compile_member_workspace(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
) -> FrontendResult<fol_lower::LoweredWorkspace> {
    let contract = package_wide_runtime_contract_for_package(package_root, "compile", config)?;
    compile_member_workspace_for_model(workspace, config, package_root, contract.fol_model)
}

fn compile_member_workspace_for_model(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    fol_model: fol_backend::BackendFolModel,
) -> FrontendResult<fol_lower::LoweredWorkspace> {
    compile_member_source_scope_for_model(workspace, config, package_root, package_root, fol_model)
}

fn compile_member_source_scope_for_model(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    source_scope: &Path,
    fol_model: fol_backend::BackendFolModel,
) -> FrontendResult<fol_lower::LoweredWorkspace> {
    let target = config
        .backend_machine_target()
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?;
    compile_member_source_scope_with_proofs(
        workspace,
        config,
        package_root,
        source_scope,
        fol_model,
        None,
        false,
        target.pointer_width(),
        Some(&target),
        None,
    )
    .map(|(lowered, _)| lowered)
}

/// Compiles one source scope through lowering and checks its proofs.
#[allow(clippy::too_many_arguments)]
pub(crate) fn compile_member_source_scope_with_proofs(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    source_scope: &Path,
    fol_model: fol_backend::BackendFolModel,
    board: Option<fol_types::TargetBoard>,
    browser_wasm: bool,
    pointer_width: u16,
    target: Option<&fol_types::ResolvedTarget>,
    artifact_c_imports: Option<&[fol_package::BuildCImportAttachment]>,
) -> FrontendResult<(fol_lower::LoweredWorkspace, crate::proof::ProofSummary)> {
    let (input, mut lowered) = front_end_member(
        workspace,
        config,
        package_root,
        source_scope,
        fol_model,
        board,
        browser_wasm,
        pointer_width,
        target,
        artifact_c_imports,
    )?;
    let pkg_label = package_root
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("package");
    crate::progress::report_stage(crate::progress::StageKind::Prove, pkg_label, None, true);
    let summary =
        crate::proof::run_proof_pass(workspace, config, package_root, &input, &mut lowered)?;
    Ok((lowered, summary))
}

/// Parses, resolves, typechecks, and lowers one source scope, collecting the
/// proof input from the resolved workspace on the way.
#[allow(clippy::too_many_arguments)]
pub(crate) fn front_end_member(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    source_scope: &Path,
    fol_model: fol_backend::BackendFolModel,
    board: Option<fol_types::TargetBoard>,
    browser_wasm: bool,
    pointer_width: u16,
    target: Option<&fol_types::ResolvedTarget>,
    artifact_c_imports: Option<&[fol_package::BuildCImportAttachment]>,
) -> FrontendResult<(fol_proof::front::ProofInput, fol_lower::LoweredWorkspace)> {
    let timings = std::env::var_os("FOL_TIMINGS").is_some();
    let t_start = std::time::Instant::now();
    validate_build_dependency_queries(workspace, config, package_root)?;
    let t_validate = t_start.elapsed();
    let display_name = package_root
        .file_name()
        .and_then(|name| name.to_str())
        .and_then(fol_stream::sanitize_package_name)
        .unwrap_or_else(|| "package".to_string());
    crate::progress::report_stage(
        crate::progress::StageKind::Parse,
        display_name.clone(),
        None,
        true,
    );
    let t_parse_0 = std::time::Instant::now();
    let syntax = fol_package::parse_directory_package_syntax(
        source_scope,
        &display_name,
        fol_package::PackageSourceKind::Package,
    )
    .map_err(FrontendError::from)?;
    let t_parse = t_parse_0.elapsed();
    let canonical_package_root = package_root.canonicalize().map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "failed to resolve package root '{}': {error}",
                package_root.display()
            ),
        )
    })?;
    // Restricting the parsed source set to an artifact directory must not
    // turn that directory into a different formal package. Package identity
    // remains anchored at the declaring package root while syntax contains
    // only the selected artifact's recursively loaded source units.
    let prepared = fol_package::PreparedPackage::new(
        fol_package::PackageIdentity {
            source_kind: fol_package::PackageSourceKind::Entry,
            canonical_root: canonical_package_root.display().to_string(),
            display_name: display_name.clone(),
        },
        syntax,
    );

    // The C imports this package declares are mounted as namespaces before
    // resolution, so ordinary `use ...: pkg` lookup reaches them.
    let c_imports = resolve_scoped_c_import_interfaces(
        workspace,
        package_root,
        fol_model,
        target,
        artifact_c_imports,
        config,
    )?;
    if browser_wasm && !c_imports.is_empty() {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "browser Wasm does not accept native C imports",
        ));
    }
    let mut resolver_config = resolver_config(workspace, config);
    resolver_config.c_imports = c_imports.clone();
    if std::env::var_os("FOL_FULL_STD").is_none() {
        if let Some(std_root_str) =
            fol_package::effective_std_root(resolver_config.std_root.as_deref())
        {
            resolver_config.allowed_std_submodules =
                compute_needed_std_submodules(package_root, &prepared, Path::new(&std_root_str));
            if timings {
                eprintln!(
                    "[fol-timings] std_filter={:?}",
                    resolver_config.allowed_std_submodules
                );
            }
        }
    }
    crate::progress::report_stage(
        crate::progress::StageKind::Resolve,
        display_name.clone(),
        None,
        true,
    );
    let t_resolve_0 = std::time::Instant::now();
    let resolved = fol_resolver::resolve_prepared_workspace_with_config(prepared, resolver_config)
        .map_err(FrontendError::from_errors)?;
    let t_resolve = t_resolve_0.elapsed();
    let t_proof_collect_0 = std::time::Instant::now();
    let input = fol_proof::front::collect(&resolved);
    let t_proof_collect = t_proof_collect_0.elapsed();
    crate::progress::report_stage(
        crate::progress::StageKind::Check,
        display_name.clone(),
        None,
        true,
    );
    let t_check_0 = std::time::Instant::now();
    let typed = fol_typecheck::Typechecker::with_config(fol_typecheck::TypecheckConfig {
        capability_model: typecheck_capability_model(fol_model),
    })
    .with_target_board(board)
    .with_browser_wasm(browser_wasm)
    .with_pointer_width(pointer_width)
    .with_c_imports(c_imports)
    .check_resolved_workspace(resolved)
    .map_err(FrontendError::from_errors)?;
    let t_check = t_check_0.elapsed();
    crate::progress::report_stage(
        crate::progress::StageKind::Lower,
        display_name.clone(),
        None,
        true,
    );
    let t_lower_0 = std::time::Instant::now();
    let lowered = fol_lower::Lowerer::new()
        .lower_typed_workspace(typed)
        .map_err(FrontendError::from_errors)?;
    let t_lower = t_lower_0.elapsed();
    if timings {
        eprintln!(
            "[fol-timings] {} total={:.1}ms validate={:.1}ms parse={:.1}ms resolve={:.1}ms proof_collect={:.1}ms typecheck={:.1}ms lower={:.1}ms",
            display_name,
            t_start.elapsed().as_secs_f64() * 1000.0,
            t_validate.as_secs_f64() * 1000.0,
            t_parse.as_secs_f64() * 1000.0,
            t_resolve.as_secs_f64() * 1000.0,
            t_proof_collect.as_secs_f64() * 1000.0,
            t_check.as_secs_f64() * 1000.0,
            t_lower.as_secs_f64() * 1000.0,
        );
    }
    Ok((input, lowered))
}

/// Check every C import provider of the selected artifact before the C
/// pipeline or a linker runs.
///
/// An import declared for one target applies to that target only, a
/// dependency's role path stays inside the dependency and is the declared
/// kind, and every provider file's own header matches the selected target.
/// Returns the resolved path of a dependency-provided provider.
fn check_c_import_providers(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    selection: &FrontendArtifactExecutionSelection,
) -> FrontendResult<std::collections::BTreeMap<String, fol_interop::H7ResolvedCImport>> {
    use fol_package::build_link_plan::{check_native_file, validate_role_path};
    use fol_package::{LinkPlanError, LinkPlanErrorKind};

    let Some(binding) = &selection.graph_binding else {
        return Ok(std::collections::BTreeMap::new());
    };
    let mut errors = Vec::new();
    let mut resolved = std::collections::BTreeMap::new();
    for import in binding.graph.c_imports_for(binding.artifact_id) {
        if let Some(declared) = &import.target {
            let applies = fol_package::ResolvedTarget::resolve(declared)
                .is_ok_and(|target| target == selection.target);
            if !applies {
                errors.push(LinkPlanError::new(
                    LinkPlanErrorKind::MissingProvider,
                    format!(
                        "C import '{}' declares its provider only for {declared}, and '{}' is \
                         being built for {}, which has no provider",
                        import.alias,
                        selection.label,
                        selection.target.as_str()
                    ),
                ));
                continue;
            }
        }
        let import_root = import
            .source_package_root
            .as_deref()
            .map(Path::new)
            .unwrap_or(selection.package_root.as_path());
        let mut entry = fol_interop::H7ResolvedCImport::default();
        let has_extra_headers = !import.extra_headers.is_empty();
        let (subject, path) = if import.header_pkg_config().is_some()
            || import.provider_pkg_config().is_some()
            || has_extra_headers
        {
            let inputs = crate::bind::resolve_attachment_inputs(
                Some(workspace),
                import_root,
                import,
                config,
            )?;
            if import.header_pkg_config().is_some() {
                entry.header = Some(inputs.header_path);
            }
            if has_extra_headers {
                entry.extra_headers = inputs.extra_headers;
            }
            entry.extra_system_include_roots = inputs.extra_system_include_roots;
            entry.extra_defines = inputs.extra_defines;
            if import.provider_pkg_config().is_some() {
                entry.provider = Some(inputs.provider_path.clone());
            }
            let subject = format!(
                "provider '{}' of C import '{}'",
                inputs.provider_path.display(),
                import.alias
            );
            (subject, inputs.provider_path)
        } else {
            match import.provider_dependency_file() {
                Some((alias, export)) => {
                    let (root, role_path) =
                        resolve_dependency_file(workspace, config, import_root, alias, export)?;
                    match validate_role_path(
                        alias,
                        &root,
                        &role_path,
                        import.provider_kind.native_kind(),
                    ) {
                        Ok(path) => {
                            entry.provider = Some(path.clone());
                            let subject = format!(
                                "provider '{role_path}' that '{alias}' exports for C import '{}'",
                                import.alias
                            );
                            (subject, path)
                        }
                        Err(error) => {
                            errors.push(error);
                            continue;
                        }
                    }
                }
                None => (
                    format!(
                        "provider '{}' of C import '{}'",
                        import.provider, import.alias
                    ),
                    import_root.join(&import.provider),
                ),
            }
        };
        errors.extend(check_native_file(
            &subject,
            &path,
            &selection.label,
            &selection.target,
        ));
        for dependency in &import.provider_dependencies {
            let subject = format!(
                "provider dependency '{dependency}' of C import '{}'",
                import.alias
            );
            let path = import_root.join(dependency);
            errors.extend(check_native_file(
                &subject,
                &path,
                &selection.label,
                &selection.target,
            ));
        }
        if entry.header.is_some()
            || !entry.extra_headers.is_empty()
            || entry.provider.is_some()
            || !entry.extra_system_include_roots.is_empty()
            || !entry.extra_defines.is_empty()
        {
            resolved.insert(import.alias.clone(), entry);
        }
    }
    if errors.is_empty() {
        return Ok(resolved);
    }
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!(
            "{} C import provider(s) of '{}' cannot be linked for {}",
            errors.len(),
            selection.label,
            selection.target.as_str()
        ),
    )
    .with_diagnostics(&errors))
}

/// A dependency's root and the role path of one file it exports.
pub(crate) fn resolve_dependency_file(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    alias: &str,
    export: &str,
) -> FrontendResult<(std::path::PathBuf, String)> {
    let evaluated = evaluate_package_build(package_root, config)?;
    let metadata = fol_package::parse_package_metadata_from_build(&package_root.join("build.fol"))
        .map_err(FrontendError::from)?;
    let root = resolve_dependency_query_root(
        package_root,
        Some(metadata.name.as_str()),
        &crate::roots::store_read_root(config, workspace),
        crate::roots::std_root(config, workspace).as_deref(),
        metadata
            .dependencies
            .iter()
            .find(|dependency| dependency.alias == alias),
        evaluated.as_ref().and_then(|evaluated| {
            evaluated
                .result
                .dependency_requests
                .iter()
                .find(|dependency| dependency.alias == alias)
        }),
    )?;
    let syntax = fol_package::parse_directory_package_syntax(
        &root,
        alias,
        fol_package::PackageSourceKind::Package,
    )
    .map_err(FrontendError::from)?;
    let surface = fol_package::build_dependency::project_dependency_surface(alias, &root, &syntax)
        .map_err(FrontendError::from)?;
    let file = surface.find_file(export).ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!("dependency '{alias}' does not export file '{export}'"),
        )
    })?;
    Ok((root, file.relative_path.clone()))
}

fn validate_build_dependency_queries(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
) -> FrontendResult<()> {
    let Some(evaluated) = evaluate_package_build(package_root, config)? else {
        return Ok(());
    };
    validate_build_dependency_queries_with_eval(workspace, config, package_root, &evaluated)
}

pub(crate) fn validate_build_dependency_queries_with_eval(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    evaluated: &fol_package::build_eval::EvaluatedBuildSource,
) -> FrontendResult<()> {
    if evaluated.evaluated.dependency_queries.is_empty() {
        return Ok(());
    }

    let build_path = package_root.join("build.fol");
    let metadata =
        fol_package::parse_package_metadata_from_build(&build_path).map_err(FrontendError::from)?;
    let package_store_root = crate::roots::store_read_root(config, workspace);
    let std_root = crate::roots::std_root(config, workspace);

    for query in &evaluated.evaluated.dependency_queries {
        let metadata_dependency = metadata
            .dependencies
            .iter()
            .find(|dependency| dependency.alias == query.dependency_alias);
        let evaluated_dependency = evaluated
            .result
            .dependency_requests
            .iter()
            .find(|dependency| dependency.alias == query.dependency_alias);
        let dependency_root = resolve_dependency_query_root(
            package_root,
            Some(metadata.name.as_str()),
            &package_store_root,
            std_root.as_deref(),
            metadata_dependency,
            evaluated_dependency,
        )?;
        let syntax = fol_package::parse_directory_package_syntax(
            &dependency_root,
            &query.dependency_alias,
            fol_package::PackageSourceKind::Package,
        )
        .map_err(FrontendError::from)?;
        let surface = fol_package::build_dependency::project_dependency_surface(
            &query.dependency_alias,
            &dependency_root,
            &syntax,
        )
        .map_err(FrontendError::from)?;
        let exported = match query.kind {
            fol_package::BuildRuntimeDependencyQueryKind::Module => {
                surface.find_module(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::Artifact => {
                surface.find_artifact(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::Step => {
                surface.find_step(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::File => {
                surface.find_file(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::Dir => {
                surface.find_dir(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::Path => {
                surface.find_path(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::GeneratedOutput => {
                surface.find_generated_output(&query.query_name).is_some()
            }
            fol_package::BuildRuntimeDependencyQueryKind::CImport => {
                evaluate_package_build(&dependency_root, config)?.is_some_and(|dep_eval| {
                    dep_eval
                        .evaluated
                        .exported_c_imports
                        .iter()
                        .any(|item| item.name == query.query_name)
                })
            }
        };
        if !exported {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "dependency '{}' does not export {} '{}'",
                    query.dependency_alias,
                    dependency_query_kind_label(query.kind),
                    query.query_name
                ),
            ));
        }
    }

    Ok(())
}

fn resolve_store_alias_root(
    package_store_root: &Path,
    parent_name: Option<&str>,
    alias: &str,
) -> std::path::PathBuf {
    if let Some(parent) = parent_name {
        let scoped = package_store_root.join(crate::fetch::scoped_store_slot_name(parent, alias));
        if scoped.join("build.fol").is_file() {
            return scoped;
        }
    }
    package_store_root.join(alias)
}

fn resolve_dependency_query_root(
    package_root: &Path,
    parent_name: Option<&str>,
    package_store_root: &Path,
    std_root: Option<&Path>,
    metadata_dependency: Option<&fol_package::PackageDependencyDecl>,
    evaluated_dependency: Option<&fol_package::DependencyRequest>,
) -> FrontendResult<std::path::PathBuf> {
    if let Some(dependency) = metadata_dependency {
        return Ok(match dependency.source_kind {
            fol_package::PackageDependencySourceKind::Local => {
                package_root.join(&dependency.target)
            }
            fol_package::PackageDependencySourceKind::PackageStore => {
                package_store_root.join(&dependency.target)
            }
            fol_package::PackageDependencySourceKind::Git => {
                resolve_store_alias_root(package_store_root, parent_name, &dependency.alias)
            }
            fol_package::PackageDependencySourceKind::Internal => {
                std_root.map(Path::to_path_buf).unwrap_or_else(|| {
                    resolve_store_alias_root(package_store_root, parent_name, &dependency.alias)
                })
            }
        });
    }

    if let Some(dependency) = evaluated_dependency {
        let local_root = package_root.join(&dependency.package);
        if local_root.join("build.fol").is_file() {
            return Ok(local_root);
        }
        let package_root = package_store_root.join(&dependency.package);
        if package_root.join("build.fol").is_file() {
            return Ok(package_root);
        }
        let alias_root =
            resolve_store_alias_root(package_store_root, parent_name, &dependency.alias);
        if alias_root.join("build.fol").is_file() {
            return Ok(alias_root);
        }
    }

    let alias = metadata_dependency
        .map(|dependency| dependency.alias.as_str())
        .or_else(|| evaluated_dependency.map(|dependency| dependency.alias.as_str()))
        .unwrap_or("<unknown>");
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!(
            "build dependency query references undeclared dependency alias '{}'",
            alias
        ),
    ))
}

fn dependency_query_kind_label(kind: fol_package::BuildRuntimeDependencyQueryKind) -> &'static str {
    match kind {
        fol_package::BuildRuntimeDependencyQueryKind::Module => "module",
        fol_package::BuildRuntimeDependencyQueryKind::Artifact => "artifact",
        fol_package::BuildRuntimeDependencyQueryKind::Step => "step",
        fol_package::BuildRuntimeDependencyQueryKind::File => "file",
        fol_package::BuildRuntimeDependencyQueryKind::Dir => "dir",
        fol_package::BuildRuntimeDependencyQueryKind::Path => "path",
        fol_package::BuildRuntimeDependencyQueryKind::GeneratedOutput => "generated output",
        fol_package::BuildRuntimeDependencyQueryKind::CImport => "c_import",
    }
}

pub(crate) fn resolve_artifact_dependency_c_imports(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    evaluated: &mut fol_build::EvaluatedBuildSource,
) -> FrontendResult<()> {
    let mut visited = std::collections::BTreeSet::new();
    resolve_artifact_dependency_c_imports_inner(
        workspace,
        config,
        package_root,
        evaluated,
        &mut visited,
    )
}

fn resolve_artifact_dependency_c_imports_inner(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    evaluated: &mut fol_build::EvaluatedBuildSource,
    visited: &mut std::collections::BTreeSet<std::path::PathBuf>,
) -> FrontendResult<()> {
    let canonical_package_root = package_root
        .canonicalize()
        .unwrap_or_else(|_| package_root.to_path_buf());
    if !visited.insert(canonical_package_root.clone()) {
        return Ok(());
    }

    let build_path = package_root.join("build.fol");
    let pending = evaluated.evaluated.artifact_dependency_c_imports.clone();
    if pending.is_empty() && !build_path.is_file() {
        return Ok(());
    }
    let (parent_name, metadata_dependencies) =
        match fol_package::parse_package_metadata_from_build(&build_path) {
            Ok(meta) => (Some(meta.name), meta.dependencies),
            Err(error) if !pending.is_empty() => return Err(FrontendError::from(error)),
            Err(_) => (None, Vec::new()),
        };
    let has_non_internal_dep = metadata_dependencies
        .iter()
        .any(|dep| dep.source_kind != fol_package::PackageDependencySourceKind::Internal)
        || evaluated
            .result
            .dependency_requests
            .iter()
            .any(|dep| dep.package != "standard");
    if pending.is_empty() && !has_non_internal_dep {
        return Ok(());
    }

    let package_store_root = crate::roots::store_read_root(config, workspace);
    let std_root = crate::roots::std_root(config, workspace);

    for req in pending {
        let metadata_dependency = metadata_dependencies
            .iter()
            .find(|dependency| dependency.alias == req.dependency_alias);
        let evaluated_dependency = evaluated
            .result
            .dependency_requests
            .iter()
            .find(|dependency| dependency.alias == req.dependency_alias);
        let dep_root = resolve_dependency_query_root(
            package_root,
            parent_name.as_deref(),
            &package_store_root,
            std_root.as_deref(),
            metadata_dependency,
            evaluated_dependency,
        )?;
        let dep_eval = evaluate_package_build(&dep_root, config)?.ok_or_else(|| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "dependency '{}' at '{}' has no semantic build.fol exporting c_import '{}'",
                    req.dependency_alias,
                    dep_root.display(),
                    req.export_name
                ),
            )
        })?;
        let exported = dep_eval
            .evaluated
            .exported_c_imports
            .iter()
            .find(|item| item.name == req.export_name)
            .ok_or_else(|| {
                FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "dependency '{}' does not export c_import '{}'",
                        req.dependency_alias, req.export_name
                    ),
                )
            })?;
        let artifact_id = evaluated
            .result
            .graph
            .artifacts()
            .iter()
            .find(|artifact| artifact.name == req.artifact)
            .map(|artifact| artifact.id)
            .ok_or_else(|| {
                FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "unknown artifact '{}' in use_c_import for '{}.{}'",
                        req.artifact, req.dependency_alias, req.export_name
                    ),
                )
            })?;
        let mut decl = exported.declaration.clone();
        if let Some(alias_override) = req.alias_override {
            decl.alias = alias_override;
        }
        let canonical_dep_root = dep_root.canonicalize().unwrap_or_else(|_| dep_root.clone());
        decl.source_package_root = Some(canonical_dep_root.display().to_string());
        let attachment = evaluated
            .result
            .graph
            .add_c_import(artifact_id, decl)
            .map_err(|error| {
                FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
            })?;
        if let Some(runtime_artifact) = evaluated
            .evaluated
            .artifacts
            .iter_mut()
            .find(|artifact| artifact.artifact_id == artifact_id)
        {
            runtime_artifact.c_imports.push(attachment);
        }
    }

    let mut dependency_roots = Vec::new();
    let mut seen_dep_roots = std::collections::BTreeSet::new();
    for dep in &metadata_dependencies {
        if dep.source_kind == fol_package::PackageDependencySourceKind::Internal {
            continue;
        }
        let dep_root = resolve_dependency_query_root(
            package_root,
            parent_name.as_deref(),
            &package_store_root,
            std_root.as_deref(),
            Some(dep),
            None,
        )?;
        if dep_root.join("build.fol").is_file() {
            let canonical = dep_root.canonicalize().unwrap_or_else(|_| dep_root.clone());
            if seen_dep_roots.insert(canonical) {
                dependency_roots.push(dep_root);
            }
        }
    }
    for req in &evaluated.result.dependency_requests {
        if req.package == "standard"
            || metadata_dependencies
                .iter()
                .any(|dep| dep.alias == req.alias)
        {
            continue;
        }
        if let Ok(dep_root) = resolve_dependency_query_root(
            package_root,
            parent_name.as_deref(),
            &package_store_root,
            std_root.as_deref(),
            None,
            Some(req),
        ) {
            if dep_root.join("build.fol").is_file() {
                let canonical = dep_root.canonicalize().unwrap_or_else(|_| dep_root.clone());
                if seen_dep_roots.insert(canonical) {
                    dependency_roots.push(dep_root);
                }
            }
        }
    }

    let mut transitive_decls = Vec::new();
    for dep_root in dependency_roots {
        let Some(mut dep_eval) = evaluate_package_build(&dep_root, config)? else {
            continue;
        };
        resolve_artifact_dependency_c_imports_inner(
            workspace,
            config,
            &dep_root,
            &mut dep_eval,
            visited,
        )?;
        let library_ids: std::collections::BTreeSet<_> = dep_eval
            .result
            .graph
            .artifacts()
            .iter()
            .filter(|artifact| {
                matches!(
                    artifact.kind,
                    fol_package::BuildArtifactKind::StaticLibrary
                        | fol_package::BuildArtifactKind::SharedLibrary
                        | fol_package::BuildArtifactKind::Object
                )
            })
            .map(|artifact| artifact.id)
            .collect();
        if library_ids.is_empty() {
            continue;
        }
        let canonical_dep_root = dep_root
            .canonicalize()
            .unwrap_or_else(|_| dep_root.clone())
            .display()
            .to_string();
        for attachment in dep_eval.result.graph.c_imports() {
            if !library_ids.contains(&attachment.artifact_id) {
                continue;
            }
            let decl = c_import_attachment_to_declaration(attachment, &canonical_dep_root);
            transitive_decls.push(decl);
        }
    }

    if transitive_decls.is_empty() {
        return Ok(());
    }

    let target_artifacts: Vec<(fol_package::BuildArtifactId, String)> = evaluated
        .result
        .graph
        .artifacts()
        .iter()
        .map(|artifact| (artifact.id, artifact.name.clone()))
        .collect();
    let canonical_package_root_str = canonical_package_root.display().to_string();
    for (artifact_id, artifact_name) in target_artifacts {
        for decl in &transitive_decls {
            if let Some(existing) = evaluated
                .result
                .graph
                .c_imports_for(artifact_id)
                .find(|existing| existing.alias == decl.alias)
            {
                if c_import_matches_declaration(existing, decl, &canonical_package_root_str) {
                    continue;
                }
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "conflicting transitive C import alias '{}' on artifact '{}': '{}' ({}) vs '{}' ({})",
                        decl.alias,
                        artifact_name,
                        existing.header,
                        existing.provider,
                        decl.header,
                        decl.provider
                    ),
                ));
            }
            let attachment = evaluated
                .result
                .graph
                .add_c_import(artifact_id, decl.clone())
                .map_err(|error| {
                    FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
                })?;
            if let Some(runtime_artifact) = evaluated
                .evaluated
                .artifacts
                .iter_mut()
                .find(|artifact| artifact.artifact_id == artifact_id)
            {
                runtime_artifact.c_imports.push(attachment);
            }
        }
    }
    Ok(())
}

fn c_import_attachment_to_declaration(
    attachment: &fol_package::BuildCImportAttachment,
    default_source_root: &str,
) -> fol_package::BuildCImportDeclaration {
    fol_package::BuildCImportDeclaration {
        alias: attachment.alias.clone(),
        header: attachment.header.clone(),
        extra_headers: attachment.extra_headers.clone(),
        provider: attachment.provider.clone(),
        provider_kind: Some(attachment.provider_kind),
        overlay: attachment.overlay.clone(),
        target: attachment.target.clone(),
        dialect: attachment.dialect.clone(),
        compiler: attachment.compiler.clone(),
        sysroot: attachment.sysroot.clone(),
        include_roots: attachment.include_roots.clone(),
        system_include_roots: attachment.system_include_roots.clone(),
        defines: attachment.defines.clone(),
        system_headers: attachment.system_headers.clone(),
        library_paths: attachment.library_paths.clone(),
        provider_dependencies: attachment.provider_dependencies.clone(),
        source_package_root: attachment
            .source_package_root
            .clone()
            .or_else(|| Some(default_source_root.to_string())),
    }
}

fn c_import_matches_declaration(
    existing: &fol_package::BuildCImportAttachment,
    decl: &fol_package::BuildCImportDeclaration,
    default_package_root: &str,
) -> bool {
    let existing_root = existing
        .source_package_root
        .as_deref()
        .unwrap_or(default_package_root);
    let decl_root = decl
        .source_package_root
        .as_deref()
        .unwrap_or(default_package_root);
    let same_header = existing.header == decl.header
        && (existing.header_pkg_config().is_some()
            || Path::new(&existing.header).is_absolute()
            || existing_root == decl_root);
    let same_provider = existing.provider == decl.provider
        && existing.provider_kind == decl.provider_kind.unwrap_or_default()
        && (existing.provider_pkg_config().is_some()
            || Path::new(&existing.provider).is_absolute()
            || existing_root == decl_root);
    same_header && same_provider
}

fn compile_member_workspace_targeted(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    selection: &FrontendArtifactExecutionSelection,
) -> FrontendResult<fol_lower::LoweredWorkspace> {
    compile_member_workspace_targeted_with_proofs(workspace, config, selection, false)
        .map(|(lowered, _)| lowered)
}

fn compile_member_workspace_targeted_with_proofs(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    selection: &FrontendArtifactExecutionSelection,
    allow_proof_only: bool,
) -> FrontendResult<(fol_lower::LoweredWorkspace, crate::proof::ProofSummary)> {
    let package_root = &selection.package_root;
    let fol_model = selection.fol_model;
    let Some(root_module) = selection.root_module.as_deref() else {
        let target = config.backend_machine_target().map_err(|error| {
            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
        })?;
        return compile_member_source_scope_with_proofs(
            workspace,
            config,
            package_root,
            package_root,
            fol_model,
            None,
            false,
            target.pointer_width(),
            Some(&target),
            None,
        );
    };
    let (source_scope, canonical_root) = isolated_artifact_source_scope(
        package_root,
        root_module,
        fol_model,
        &selection.artifact_capabilities,
    )?;
    let target_artifact = selection
        .graph_binding
        .as_ref()
        .and_then(|binding| binding.graph.artifact(binding.artifact_id));
    let board = target_artifact.and_then(|artifact| artifact.board);
    let browser_wasm = target_artifact.is_some_and(|artifact| {
        artifact.target.execution() == fol_types::TargetExecution::BrowserWasm
    });
    let (lowered, summary) = compile_member_source_scope_with_proofs(
        workspace,
        config,
        package_root,
        &source_scope,
        fol_model,
        board,
        browser_wasm,
        selection.target.pointer_width(),
        Some(&selection.target),
        Some(&selection.c_imports),
    )?;

    let matching_candidates = lowered
        .entry_candidates()
        .iter()
        .filter(|candidate| {
            entry_candidate_matches_root_module(&lowered, candidate, &canonical_root)
        })
        .cloned()
        .collect::<Vec<_>>();
    if matching_candidates.is_empty()
        && selection.requires_entry_point()
        && !(allow_proof_only && summary.has_proofs)
    {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "workspace package '{}' does not expose a runnable entry for build root '{}'",
                package_root.display(),
                root_module
            ),
        ));
    }
    Ok((lowered.with_entry_candidates(matching_candidates), summary))
}

fn entry_candidate_matches_root_module(
    lowered: &fol_lower::LoweredWorkspace,
    candidate: &fol_lower::LoweredEntryCandidate,
    canonical_root: &Path,
) -> bool {
    let Some(package) = lowered.package(&candidate.package_identity) else {
        return false;
    };
    let Some(routine) = package.routine_decls.get(&candidate.routine_id) else {
        return false;
    };
    let Some(source_unit_id) = routine.source_unit_id else {
        return false;
    };
    let Some(source_unit) = package
        .source_units
        .iter()
        .find(|unit| unit.source_unit_id == source_unit_id)
    else {
        return false;
    };
    Path::new(&source_unit.path)
        .canonicalize()
        .map(|source| source == canonical_root)
        .unwrap_or(false)
}

fn resolver_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> fol_resolver::ResolverConfig {
    crate::roots::workspace_resolver_config(config, workspace)
}

type StdModuleGraph = (
    std::collections::BTreeSet<String>,
    std::collections::BTreeMap<String, Vec<String>>,
);

fn cached_std_module_graph(std_root: &Path) -> Option<StdModuleGraph> {
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;
    type CacheMap = std::sync::Mutex<std::collections::HashMap<PathBuf, Option<StdModuleGraph>>>;
    static CACHE: std::sync::OnceLock<CacheMap> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(std_root)
        .cloned()
    {
        return hit;
    }
    let computed = (|| -> Option<StdModuleGraph> {
        let std_lib_path = std_root.join("lib.fol");
        let std_lib_text = std::fs::read_to_string(&std_lib_path).ok()?;
        let mut known_mods = BTreeSet::new();
        for raw_line in std_lib_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let rest = line.strip_prefix("use ")?.trim();
            let colon = rest.find(':')?;
            let name = rest[..colon].trim();
            let after_colon = rest[colon + 1..].trim();
            if !after_colon.starts_with("loc") || !after_colon.contains(&format!("\"{name}\"")) {
                return None;
            }
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                known_mods.insert(name.to_string());
            } else {
                return None;
            }
        }
        if known_mods.is_empty() {
            return None;
        }
        let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for module in &known_mods {
            let mut mod_deps = BTreeSet::new();
            let dir = std_root.join(module);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("fol") {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    let bytes = text.as_bytes();
                    let mut search_from = 0usize;
                    while let Some(pos) = text[search_from..].find("\"../") {
                        let start = search_from + pos + 4;
                        let mut end = start;
                        while end < bytes.len()
                            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                        {
                            end += 1;
                        }
                        let dep = &text[start..end];
                        if known_mods.contains(dep) {
                            mod_deps.insert(dep.to_string());
                        }
                        search_from = end.max(start);
                    }
                }
            }
            deps.insert(module.clone(), mod_deps.into_iter().collect());
        }
        Some((known_mods, deps))
    })();
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(std_root.to_path_buf(), computed.clone());
    computed
}

/// Computes the exact transitive set of bundled `std` submodules referenced by
/// `prepared`, or returns `None` to fall back to loading all of `std`.
fn compute_needed_std_submodules(
    package_root: &Path,
    prepared: &fol_package::PreparedPackage,
    std_root: &Path,
) -> Option<std::collections::BTreeSet<String>> {
    use fol_package::PackageDependencySourceKind;
    use fol_parser::ast::AstNode;
    use std::collections::{BTreeSet, VecDeque};
    use std::path::PathBuf;

    let build_path = package_root.join("build.fol");
    if build_path.is_file() {
        let meta = fol_package::parse_package_metadata_from_build(&build_path).ok()?;
        let has_other_deps = meta.dependencies.iter().any(|dep| {
            !(dep.source_kind == PackageDependencySourceKind::Internal && dep.target == "standard")
        });
        if has_other_deps {
            return None;
        }
    }

    let (known_mods, std_deps) = cached_std_module_graph(std_root)?;
    let canonical_pkg_root = std::fs::canonicalize(package_root).ok()?;

    let mut std_aliases = BTreeSet::new();
    let mut needed = BTreeSet::new();
    let mut has_loc_import = false;
    for unit in &prepared.syntax.source_units {
        let unit_dir = Path::new(&unit.path).parent().unwrap_or(package_root);
        for item in &unit.items {
            let mut inner = &item.node;
            while let AstNode::Commented { node, .. } = inner {
                inner = node;
            }
            if let AstNode::UseDecl {
                name,
                path_type,
                import_target,
                path_segments,
                ..
            } = inner
            {
                let first_seg = path_segments
                    .first()
                    .map(|s| s.spelling.as_str())
                    .unwrap_or_else(|| import_target.split('/').next().unwrap_or(""));
                let is_loc = matches!(path_type, fol_parser::ast::FolType::Location { .. });
                let is_pkg = matches!(path_type, fol_parser::ast::FolType::Package { .. });
                if is_loc {
                    has_loc_import = true;
                    let target = fol_package::resolve_directory_target(unit_dir, import_target);
                    let canon = std::fs::canonicalize(&target).ok()?;
                    if !canon.starts_with(&canonical_pkg_root) {
                        return None;
                    }
                }
                if is_pkg && (first_seg == "std" || first_seg == "standard") {
                    if let Some(sub) = path_segments.get(1) {
                        if known_mods.contains(&sub.spelling) {
                            needed.insert(sub.spelling.clone());
                        }
                    } else if let Some(sub) = import_target.split('/').nth(1) {
                        if known_mods.contains(sub) {
                            needed.insert(sub.to_string());
                        }
                    } else {
                        std_aliases.insert(name.clone());
                    }
                }
            }
        }
    }

    if has_loc_import || !std_aliases.is_empty() {
        let mut pkg_fol_files: Vec<PathBuf> = Vec::new();
        let mut dir_queue: VecDeque<PathBuf> = VecDeque::new();
        dir_queue.push_back(canonical_pkg_root.clone());
        while let Some(dir) = dir_queue.pop_front() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if path.is_dir() {
                    if !matches!(name_str.as_ref(), ".fol" | "target" | ".git") {
                        dir_queue.push_back(path);
                    }
                } else if path.extension().and_then(|e| e.to_str()) == Some("fol")
                    && name_str != "build.fol"
                {
                    pkg_fol_files.push(path);
                }
            }
        }
        let mut file_texts: Vec<(PathBuf, String)> = Vec::with_capacity(pkg_fol_files.len());
        for file_path in pkg_fol_files {
            let text = std::fs::read_to_string(&file_path).ok()?;
            let file_dir = file_path.parent().unwrap_or(&canonical_pkg_root);
            for raw_line in text.lines() {
                let line = raw_line.trim();
                if let Some(rest) = line.strip_prefix("use ") {
                    if let Some(colon) = rest.find(':') {
                        let alias = rest[..colon].trim();
                        let rhs = rest[colon + 1..].trim();
                        if rhs.starts_with("loc") {
                            if let Some(q1) = rhs.find('"') {
                                if let Some(q2) = rhs[q1 + 1..].find('"') {
                                    let target_str = &rhs[q1 + 1..q1 + 1 + q2];
                                    let target =
                                        fol_package::resolve_directory_target(file_dir, target_str);
                                    let Ok(canon) = std::fs::canonicalize(&target) else {
                                        return None;
                                    };
                                    if !canon.starts_with(&canonical_pkg_root) {
                                        return None;
                                    }
                                }
                            }
                        } else if rhs.starts_with("pkg") {
                            if let Some(q1) = rhs.find('"') {
                                if let Some(q2) = rhs[q1 + 1..].find('"') {
                                    let target_str = &rhs[q1 + 1..q1 + 1 + q2];
                                    let mut parts = target_str.split('/');
                                    if matches!(parts.next(), Some("std" | "standard")) {
                                        if let Some(sub) = parts.next() {
                                            if known_mods.contains(sub) {
                                                needed.insert(sub.to_string());
                                            }
                                        } else if !alias.is_empty() {
                                            std_aliases.insert(alias.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            file_texts.push((file_path, text));
        }

        for (_path, text) in &file_texts {
            let bytes = text.as_bytes();
            for alias in &std_aliases {
                let needle = format!("{alias}::");
                let mut search_from = 0usize;
                while let Some(pos) = text[search_from..].find(&needle) {
                    let start = search_from + pos + needle.len();
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    let ident = &text[start..end];
                    if known_mods.contains(ident) {
                        needed.insert(ident.to_string());
                    }
                    search_from = end.max(start);
                }
            }
        }
    }

    if std_aliases.is_empty() && needed.is_empty() {
        return None;
    }

    let mut queue: VecDeque<String> = needed.iter().cloned().collect();
    while let Some(module) = queue.pop_front() {
        if let Some(deps) = std_deps.get(&module) {
            for dep in deps {
                if needed.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }

    Some(needed)
}

fn resolve_scoped_c_import_interfaces(
    workspace: &FrontendWorkspace,
    package_root: &Path,
    fol_model: fol_backend::BackendFolModel,
    target: Option<&fol_types::ResolvedTarget>,
    artifact_c_imports: Option<&[fol_package::BuildCImportAttachment]>,
    config: &FrontendConfig,
) -> FrontendResult<Vec<fol_abi::ImportedInterface>> {
    let owned_attachments;
    let attachments = match artifact_c_imports {
        Some(scoped) => scoped,
        None => {
            let Some(mut evaluated) = evaluate_package_build(package_root, config)? else {
                return Ok(Vec::new());
            };
            resolve_artifact_dependency_c_imports(workspace, config, package_root, &mut evaluated)?;
            owned_attachments = evaluated.result.graph.c_imports().to_vec();
            owned_attachments.as_slice()
        }
    };
    if !attachments
        .iter()
        .any(|attachment| attachment.overlay.is_some())
    {
        return Ok(Vec::new());
    }
    let resolved_target;
    let target = match target {
        Some(target) => target,
        None => {
            resolved_target = config.backend_machine_target().map_err(|error| {
                FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
            })?;
            &resolved_target
        }
    };
    let model = match fol_model {
        fol_backend::BackendFolModel::Core => fol_abi::CapabilityModel::Core,
        fol_backend::BackendFolModel::Memo => fol_abi::CapabilityModel::Memo,
        fol_backend::BackendFolModel::Std => fol_abi::CapabilityModel::Std,
    };
    crate::bind::load_c_import_interfaces(
        Some(workspace),
        package_root,
        attachments,
        target,
        model,
        config,
    )
}

pub(crate) fn typecheck_capability_model(
    fol_model: fol_backend::BackendFolModel,
) -> fol_typecheck::TypecheckCapabilityModel {
    match fol_model {
        fol_backend::BackendFolModel::Core => fol_typecheck::TypecheckCapabilityModel::Core,
        fol_backend::BackendFolModel::Memo => fol_typecheck::TypecheckCapabilityModel::Memo,
        fol_backend::BackendFolModel::Std => fol_typecheck::TypecheckCapabilityModel::Std,
    }
}

fn backend_config(
    config: &FrontendConfig,
    fol_model: fol_backend::BackendFolModel,
    target: fol_types::ResolvedTarget,
    optimize: fol_package::BuildOptimizeMode,
) -> fol_backend::BackendConfig {
    fol_backend::BackendConfig {
        fol_model,
        machine_target: target,
        build_profile: backend_build_profile_for_optimize(optimize),
        keep_build_dir: config.keep_build_dir,
        ..fol_backend::BackendConfig::default()
    }
}

/// The `--sanitize` / `FOL_SANITIZE` list, refused by name when it is not one.
pub(crate) fn requested_sanitizers(
    config: &FrontendConfig,
) -> FrontendResult<Vec<fol_backend::BackendSanitizer>> {
    match config.sanitize_override.as_deref() {
        None => Ok(Vec::new()),
        Some(raw) => fol_backend::BackendSanitizer::parse_list(raw)
            .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error)),
    }
}

pub(crate) fn backend_build_profile_for_optimize(
    optimize: fol_package::BuildOptimizeMode,
) -> fol_backend::BackendBuildProfile {
    match optimize {
        fol_package::BuildOptimizeMode::Debug => fol_backend::BackendBuildProfile::Debug,
        fol_package::BuildOptimizeMode::ReleaseSafe => fol_backend::BackendBuildProfile::Release,
        fol_package::BuildOptimizeMode::ReleaseFast => {
            fol_backend::BackendBuildProfile::ReleaseFast
        }
        fol_package::BuildOptimizeMode::ReleaseSmall => {
            fol_backend::BackendBuildProfile::ReleaseSmall
        }
    }
}

fn effective_output_profile(
    requested: FrontendProfile,
    selections: &[FrontendArtifactExecutionSelection],
) -> FrontendResult<FrontendProfile> {
    let Some(first) = selections.first() else {
        return Ok(requested);
    };
    // Evaluated artifact optimization is authoritative after graph planning,
    // so an explicit optimize override cannot leave rustc output under the
    // opposite frontend profile directory.
    let effective = first.output_profile();
    if selections
        .iter()
        .any(|selection| selection.output_profile() != effective)
    {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            "selected artifacts mix debug and release build profiles and cannot share one output identity",
        ));
    }
    Ok(effective)
}

fn ensure_host_runnable_target(config: &FrontendConfig, command: &str) -> FrontendResult<()> {
    let target = config
        .backend_machine_target()
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?;
    ensure_resolved_target_runs_on_host(&target, command)
}

fn ensure_resolved_target_runs_on_host(
    target: &fol_types::ResolvedTarget,
    command: &str,
) -> FrontendResult<()> {
    if target
        .runs_on_host()
        .map_err(|error| FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string()))?
    {
        return Ok(());
    }
    let selected = target.as_str();
    let host = FrontendConfig::host_rust_target_triple().unwrap_or("unknown-host");
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!("{command} command cannot execute target '{selected}' on host '{host}'"),
    ))
}

fn test_workspace_selected_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    selected_package: Option<&str>,
) -> FrontendResult<FrontendCommandResult> {
    if !config.proof_only {
        ensure_host_runnable_target(config, "test")?;
    }
    let selected_members = selected_workspace_members(workspace, selected_package)?;
    let runtime_contracts = selected_members
        .iter()
        .map(|member| package_wide_runtime_contract_for_package(&member.root, "test", config))
        .collect::<FrontendResult<Vec<_>>>()?;
    let mut result = FrontendCommandResult::new("test", "tested 0 workspace package(s)");
    let mut proofs = crate::proof::ProofSummary::default();
    let mut tested_count = 0usize;

    for (member, contract) in selected_members.iter().zip(runtime_contracts.iter()) {
        let member_workspace = FrontendWorkspace {
            root: workspace.root.clone(),
            members: vec![member.clone()],
            std_root_override: workspace.std_root_override.clone(),
            package_store_root_override: workspace.package_store_root_override.clone(),
            build_root: workspace.build_root.clone(),
            cache_root: workspace.cache_root.clone(),
            git_cache_root: workspace.git_cache_root.clone(),
            install_prefix: workspace.install_prefix.clone(),
        };
        let target = config.backend_machine_target().map_err(|error| {
            FrontendError::new(FrontendErrorKind::InvalidInput, error.to_string())
        })?;
        let (lowered, summary) = compile_member_source_scope_with_proofs(
            &member_workspace,
            config,
            &member.root,
            &member.root,
            contract.fol_model,
            None,
            false,
            target.pointer_width(),
            Some(&target),
            None,
        )?;
        let member_has_proofs = summary.has_proofs;
        proofs.absorb(summary);
        if config.proof_only || (lowered.entry_candidates().is_empty() && member_has_proofs) {
            tested_count += 1;
            continue;
        }
        let member_result = run_workspace_with_config(&member_workspace, config)?;
        result.artifacts.extend(member_result.artifacts);
        tested_count += 1;
    }

    result.summary = format!(
        "tested {tested_count} workspace package(s) ({}, bundled_std={}/{}){}",
        summarize_capability_modes(
            runtime_contracts
                .iter()
                .map(|contract| contract.capability_model)
        ),
        runtime_contracts
            .iter()
            .filter(|contract| contract.has_bundled_std)
            .count(),
        runtime_contracts.len(),
        proofs.render()
    );
    Ok(result)
}

fn selected_workspace_members(
    workspace: &FrontendWorkspace,
    selected_package: Option<&str>,
) -> FrontendResult<Vec<crate::PackageRoot>> {
    match selected_package {
        Some(selected_package) => workspace
            .members
            .iter()
            .find(|member| {
                member.root.file_name().and_then(|name| name.to_str()) == Some(selected_package)
            })
            .cloned()
            .map(|member| vec![member])
            .ok_or_else(|| {
                FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!("workspace package '{selected_package}' was not found"),
                )
            }),
        None => Ok(workspace.members.clone()),
    }
}

/// Print what is about to be built, before it is built.
///
/// A build that takes a while should say which artifact, target, and model it
/// selected while there is still time to notice it picked the wrong one. The
/// existing summary reports the same facts after the fact, and never reports
/// the artifact kind at all.
///
/// Human mode only: the machine-readable modes carry the same facts in their
/// structured result, and a stray line would corrupt them.
fn announce_selected_artifact(
    config: &FrontendConfig,
    selection: &FrontendArtifactExecutionSelection,
    plan: Option<&fol_package::ResolvedArtifactPlan>,
) {
    use crate::ansi::Colored;
    if config.output.mode != crate::output::OutputMode::Human {
        return;
    }
    let kind = plan.map(|plan| plan.kind.as_str()).unwrap_or("package");
    let model = match selection.fol_model {
        fol_backend::BackendFolModel::Core => "core",
        fol_backend::BackendFolModel::Memo => "memo",
        fol_backend::BackendFolModel::Std => "std",
    };
    let line = format!(
        "{} {} {} {} {} {}",
        "building".cyan().bold(),
        selection.label.as_str().bold(),
        format!("[{kind}]").yellow(),
        "for".dim(),
        selection.target.as_str().bright_black(),
        format!("({model})").dim(),
    );
    crate::progress::emit_above(&line);
}

/// The frontend role a backend product is reported under.
fn frontend_role_for_product(kind: fol_backend::BackendProductKind) -> FrontendArtifactKind {
    match kind {
        fol_backend::BackendProductKind::Executable
        | fol_backend::BackendProductKind::TestExecutable => FrontendArtifactKind::Binary,
        fol_backend::BackendProductKind::StaticLibrary => FrontendArtifactKind::StaticLibrary,
        fol_backend::BackendProductKind::SharedLibrary => FrontendArtifactKind::SharedLibrary,
        fol_backend::BackendProductKind::Object => FrontendArtifactKind::Object,
    }
}

/// Execute one artifact's compilation as a graph action.
///
/// The action graph owns the ordering, the declared output, and the
/// missing-output rule; `fol-backend` supplies the compile step itself, because
/// `fol-build` depends on neither and cannot call it.
fn validate_run_action_artifact(artifact: &str) -> Result<std::path::PathBuf, String> {
    let rel = std::path::Path::new(artifact);
    let mut has_normal = false;
    for component in rel.components() {
        match component {
            std::path::Component::Normal(_) => has_normal = true,
            std::path::Component::CurDir => {}
            std::path::Component::RootDir
            | std::path::Component::Prefix(_)
            | std::path::Component::ParentDir => {
                return Err(format!(
                    "run action artifact '{artifact}' must be a relative path inside staging"
                ));
            }
        }
    }
    if !has_normal {
        return Err(format!(
            "run action artifact '{artifact}' must be a non-empty relative path inside staging"
        ));
    }
    Ok(rel.to_path_buf())
}

fn resolve_run_action_executable(
    artifact: &str,
    staging: &std::path::Path,
    produced: Option<&(String, fol_backend::BackendArtifact)>,
) -> Result<std::path::PathBuf, String> {
    let rel = validate_run_action_artifact(artifact)?;
    if let Some((
        produced_artifact,
        fol_backend::BackendArtifact::CompiledBinary { binary_path, .. },
    )) = produced
    {
        if produced_artifact == artifact {
            return Ok(std::path::PathBuf::from(binary_path));
        }
    }
    let candidate = staging.join(&rel);
    if !candidate.is_file() {
        return Err(format!(
            "run action for '{artifact}' has no compiled executable"
        ));
    }
    let canonical_staging = staging.canonicalize().map_err(|error| {
        format!(
            "run action staging directory '{}' could not be resolved: {error}",
            staging.display()
        )
    })?;
    let canonical_candidate = candidate.canonicalize().map_err(|error| {
        format!("run action artifact '{artifact}' could not be resolved: {error}")
    })?;
    if !canonical_candidate.starts_with(&canonical_staging) {
        return Err(format!(
            "run action artifact '{artifact}' escapes staging directory '{}'",
            staging.display()
        ));
    }
    Ok(canonical_candidate)
}

fn run_compile_action(
    label: &str,
    session: &fol_backend::BackendSession,
    config: &fol_backend::BackendConfig,
    output_root: &std::path::Path,
) -> FrontendResult<fol_backend::BackendArtifact> {
    use fol_package::build_action::{BuildActionOutput, BuildActionPayload};

    struct BackendCompile<'a> {
        session: &'a fol_backend::BackendSession,
        config: &'a fol_backend::BackendConfig,
        output_root: &'a std::path::Path,
        produced: Option<(String, fol_backend::BackendArtifact)>,
    }

    impl fol_package::build_materialize::ActionExecutor for BackendCompile<'_> {
        fn compile(&mut self, artifact: &str, _staging: &std::path::Path) -> Result<(), String> {
            let emitted = crate::progress::with_backend_progress(artifact, || {
                fol_backend::emit_backend_artifact(self.session, self.config, self.output_root)
            })
            .map_err(|error| error.to_string())?;
            self.produced = Some((artifact.to_string(), emitted));
            Ok(())
        }

        fn codegen(
            &mut self,
            generator: &str,
            args: &[String],
            staging: &std::path::Path,
        ) -> Result<(), String> {
            fol_build::action_trust::check_tool_is_runnable(
                generator,
                fol_build::action_trust::ToolProvenance::System,
            )
            .map_err(|error| error.to_string())?;
            let output = std::process::Command::new(generator)
                .args(args)
                .current_dir(staging)
                .output()
                .map_err(|error| format!("code generator '{generator}' could not run: {error}"))?;
            if output.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                Err(format!(
                    "code generator '{generator}' failed ({}): {stderr}",
                    output.status
                ))
            }
        }

        fn run(
            &mut self,
            artifact: &str,
            args: &[String],
            staging: &std::path::Path,
        ) -> Result<(), String> {
            let executable =
                resolve_run_action_executable(artifact, staging, self.produced.as_ref())?;
            let output = std::process::Command::new(&executable)
                .args(args)
                .current_dir(staging)
                .output()
                .map_err(|error| {
                    format!(
                        "run action for '{artifact}' ({}) could not start: {error}",
                        executable.display()
                    )
                })?;
            if output.status.success() {
                Ok(())
            } else {
                let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
                Err(format!(
                    "run action for '{artifact}' failed ({}): {stderr}",
                    output.status
                ))
            }
        }
    }

    let mut graph = fol_package::build_action_graph::BuildActionGraph::new();
    let compile = graph.add_action(
        format!("compile:{label}"),
        BuildActionPayload::Compile {
            artifact: label.to_string(),
        },
    );
    // The compiled binary lands in the backend's own build tree rather than the
    // staging tree, so it is declared with no output path here; the backend
    // artifact it returns is the proof it ran.
    graph
        .action_mut(compile)
        .expect("the action was just added")
        .outputs = Vec::<BuildActionOutput>::new();

    let mut executor = BackendCompile {
        session,
        config,
        output_root,
        produced: None,
    };
    let staging = output_root.join(".fol/action-staging");
    fol_package::build_materialize::materialize_with(
        &graph,
        &[],
        &[compile],
        &staging,
        &staging.join("published"),
        &mut executor,
    )
    .map_err(|error| FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string()))?;

    executor
        .produced
        .map(|(_, artifact)| artifact)
        .ok_or_else(|| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                "the compile action reported success without producing an artifact",
            )
        })
}

pub(super) enum ResolvedDependencyExport {
    Path {
        dep_root: std::path::PathBuf,
        relative_path: String,
    },
    InlineBytes(Vec<u8>),
    DeferredGenerated,
}

pub(super) fn resolve_dependency_exported_path(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    alias: &str,
    export_name: &str,
    expected_kind: fol_build::BuildRuntimeDependencyExportKind,
) -> FrontendResult<ResolvedDependencyExport> {
    let build_path = package_root.join("build.fol");
    let (parent_name, metadata_deps) = fol_package::parse_package_metadata_from_build(&build_path)
        .map(|metadata| (Some(metadata.name), metadata.dependencies))
        .unwrap_or_else(|_| (None, Vec::new()));
    let package_evaluated = evaluate_package_build(package_root, config)?;
    let package_store_root = crate::roots::store_read_root(config, workspace);
    let std_root = crate::roots::std_root(config, workspace);
    let metadata_dep = metadata_deps.iter().find(|dep| dep.alias == alias);
    let evaluated_dep = package_evaluated.as_ref().and_then(|evaluated| {
        evaluated
            .result
            .dependency_requests
            .iter()
            .find(|dep| dep.alias == alias)
    });
    let dep_root = resolve_dependency_query_root(
        package_root,
        parent_name.as_deref(),
        &package_store_root,
        std_root.as_deref(),
        metadata_dep,
        evaluated_dep,
    )?;
    if let Some(dep_evaluated) = evaluate_package_build(&dep_root, config)? {
        let matching_export = dep_evaluated
            .evaluated
            .dependency_exports
            .iter()
            .find(|export| {
                export.name == export_name
                    && match expected_kind {
                        fol_build::BuildRuntimeDependencyExportKind::File => matches!(
                            export.kind,
                            fol_build::BuildRuntimeDependencyExportKind::File
                                | fol_build::BuildRuntimeDependencyExportKind::Path
                                | fol_build::BuildRuntimeDependencyExportKind::GeneratedOutput
                        ),
                        other => export.kind == other,
                    }
            });
        if let Some(export) = matching_export {
            match export.kind {
                fol_build::BuildRuntimeDependencyExportKind::File => {
                    return Ok(ResolvedDependencyExport::Path {
                        dep_root,
                        relative_path: export.target_name.clone(),
                    });
                }
                fol_build::BuildRuntimeDependencyExportKind::Dir => {
                    let is_generated_dir =
                        dep_evaluated
                            .result
                            .graph
                            .generated_files()
                            .iter()
                            .any(|file| {
                                file.kind == fol_package::BuildGeneratedFileKind::GeneratedDir
                                    && file.name == export.target_name
                            });
                    if is_generated_dir && !dep_root.join(&export.target_name).exists() {
                        return Ok(ResolvedDependencyExport::DeferredGenerated);
                    }
                    return Ok(ResolvedDependencyExport::Path {
                        dep_root,
                        relative_path: export.target_name.clone(),
                    });
                }
                fol_build::BuildRuntimeDependencyExportKind::Path
                | fol_build::BuildRuntimeDependencyExportKind::GeneratedOutput => {
                    let generated_path = dep_evaluated
                        .evaluated
                        .generated_files
                        .iter()
                        .find(|file| file.name == export.target_name)
                        .map(|file| file.relative_path.clone())
                        .unwrap_or_else(|| export.target_name.clone());
                    if let Some(graph_file) = dep_evaluated
                        .result
                        .graph
                        .generated_files()
                        .iter()
                        .find(|file| file.name == generated_path)
                    {
                        match graph_file.kind {
                            fol_package::BuildGeneratedFileKind::Write => {
                                if let Some(contents) = &graph_file.contents {
                                    return Ok(ResolvedDependencyExport::InlineBytes(
                                        contents.as_bytes().to_vec(),
                                    ));
                                }
                            }
                            fol_package::BuildGeneratedFileKind::Copy => {
                                if let Some(source) = &graph_file.source_path {
                                    return Ok(ResolvedDependencyExport::Path {
                                        dep_root,
                                        relative_path: source.clone(),
                                    });
                                }
                            }
                            fol_package::BuildGeneratedFileKind::CaptureOutput
                            | fol_package::BuildGeneratedFileKind::GeneratedDir => {
                                if !dep_root.join(&generated_path).exists() {
                                    return Ok(ResolvedDependencyExport::DeferredGenerated);
                                }
                            }
                        }
                    }
                    return Ok(ResolvedDependencyExport::Path {
                        dep_root,
                        relative_path: generated_path,
                    });
                }
                _ => {}
            }
        }
    }
    Ok(ResolvedDependencyExport::Path {
        dep_root,
        relative_path: export_name.to_string(),
    })
}

fn materialize_generated_file_install(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    install_prefix: &Path,
    install: &fol_package::BuildInstall,
    generated: &fol_package::BuildGeneratedFile,
) -> FrontendResult<Option<std::path::PathBuf>> {
    crate::progress::report_stage(
        crate::progress::StageKind::Install,
        install.name.clone(),
        None,
        false,
    );
    let abs_prefix = std::path::absolute(install_prefix).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("install step '{}': {error}", install.name),
        )
    })?;
    let destination =
        std::path::absolute(Path::new(&install.projected_destination)).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("install step '{}': {error}", install.name),
            )
        })?;
    if !destination.starts_with(&abs_prefix) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "install step '{}' destination '{}' escapes install prefix '{}'",
                install.name,
                destination.display(),
                abs_prefix.display()
            ),
        ));
    }

    let bytes = match generated.kind {
        fol_package::BuildGeneratedFileKind::Write => generated
            .contents
            .as_ref()
            .map(|text| text.as_bytes().to_vec())
            .ok_or_else(|| {
                FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "install step '{}' generated file '{}' has no written contents",
                        install.name, generated.name
                    ),
                )
            })?,
        fol_package::BuildGeneratedFileKind::Copy => {
            let source_spec = generated.source_path.as_deref().unwrap_or(&generated.name);
            let resolved_source = if let Some(rest) = source_spec.strip_prefix("$dep/") {
                let Some((alias, export_name)) = rest.split_once('/') else {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "install step '{}' has invalid dependency file path '{source_spec}'",
                            install.name
                        ),
                    ));
                };
                resolve_dependency_exported_path(
                    workspace,
                    config,
                    package_root,
                    alias,
                    export_name,
                    fol_build::BuildRuntimeDependencyExportKind::File,
                )?
            } else {
                ResolvedDependencyExport::Path {
                    dep_root: package_root.to_path_buf(),
                    relative_path: source_spec.to_string(),
                }
            };
            match resolved_source {
                ResolvedDependencyExport::DeferredGenerated => return Ok(None),
                ResolvedDependencyExport::InlineBytes(inline) => inline,
                ResolvedDependencyExport::Path {
                    dep_root: source_root,
                    relative_path: source_rel,
                } => {
                    let normalized = fol_build::action_graph::canonical_relative_path(&source_rel)
                        .map_err(|reason| {
                            FrontendError::new(
                                FrontendErrorKind::InvalidInput,
                                format!(
                                    "install step '{}' source '{source_rel}': {reason}",
                                    install.name
                                ),
                            )
                        })?;
                    let canonical_root = source_root.canonicalize().map_err(|error| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!("install step '{}': {error}", install.name),
                        )
                    })?;
                    let candidate = canonical_root.join(&normalized);
                    let canonical_source = candidate.canonicalize().map_err(|error| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!(
                                "install step '{}' could not resolve source '{}': {error}",
                                install.name,
                                candidate.display()
                            ),
                        )
                    })?;
                    if !canonical_source.starts_with(&canonical_root) || !canonical_source.is_file()
                    {
                        return Err(FrontendError::new(
                            FrontendErrorKind::InvalidInput,
                            format!(
                                "install step '{}' source '{}' escapes package root",
                                install.name, source_spec
                            ),
                        ));
                    }
                    std::fs::read(&canonical_source).map_err(|error| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!(
                                "install step '{}' could not read '{}': {error}",
                                install.name,
                                canonical_source.display()
                            ),
                        )
                    })?
                }
            }
        }
        fol_package::BuildGeneratedFileKind::CaptureOutput
        | fol_package::BuildGeneratedFileKind::GeneratedDir => {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "install step '{}' cannot materialize unsupported generated kind for '{}'",
                    install.name, generated.name
                ),
            ));
        }
    };

    std::fs::create_dir_all(&abs_prefix).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "install step '{}' could not create '{}': {error}",
                install.name,
                abs_prefix.display()
            ),
        )
    })?;
    let canonical_prefix = abs_prefix.canonicalize().map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("install step '{}': {error}", install.name),
        )
    })?;
    let relative_dest = destination.strip_prefix(&abs_prefix).map_err(|_| {
        FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "install step '{}' destination escapes install prefix",
                install.name
            ),
        )
    })?;
    let mut current = canonical_prefix.clone();
    if let Some(parent) = relative_dest.parent() {
        for component in parent.components() {
            let std::path::Component::Normal(part) = component else {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "install step '{}' has unsafe destination '{}'",
                        install.name,
                        destination.display()
                    ),
                ));
            };
            current.push(part);
            match std::fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "install step '{}' destination crosses symlink or file at '{}'",
                            install.name,
                            current.display()
                        ),
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    std::fs::create_dir(&current).map_err(|err| {
                        FrontendError::new(
                            FrontendErrorKind::CommandFailed,
                            format!(
                                "install step '{}' could not create '{}': {err}",
                                install.name,
                                current.display()
                            ),
                        )
                    })?;
                }
                Err(error) => {
                    return Err(FrontendError::new(
                        FrontendErrorKind::CommandFailed,
                        format!(
                            "install step '{}' could not inspect '{}': {error}",
                            install.name,
                            current.display()
                        ),
                    ));
                }
            }
        }
    }
    let final_destination = canonical_prefix.join(relative_dest);
    if let Ok(meta) = std::fs::symlink_metadata(&final_destination) {
        if meta.file_type().is_symlink() || meta.is_dir() {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "install step '{}' refuses to overwrite symlink or directory at '{}'",
                    install.name,
                    final_destination.display()
                ),
            ));
        }
    }
    std::fs::write(&final_destination, bytes).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "install step '{}' could not write '{}': {error}",
                install.name,
                final_destination.display()
            ),
        )
    })?;
    Ok(Some(final_destination))
}
