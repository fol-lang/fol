pub use fol_build::dependency::*;

use crate::{
    BuildEvaluationInputs, BuildEvaluationOperationKind, BuildEvaluationRequest, PackageError,
    PackageErrorKind, PreparedExportMount,
};
use fol_build::executor::BuildBodyExecutor;
use fol_parser::ast::{ParsedPackage, ParsedSourceUnitKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub(crate) struct EvaluatedPackageBuild {
    pub exec_output: fol_build::executor::ExecutionOutput,
    pub plan: fol_build::BuildEvaluationResult,
}

type BuildFileCacheKey = (PathBuf, u64, std::time::SystemTime);

struct CachedEvaluatedBuild {
    evaluated: std::sync::Arc<EvaluatedPackageBuild>,
    loaded_file_stamps: Vec<BuildFileCacheKey>,
}

type BuildFileCacheMap = std::collections::HashMap<BuildFileCacheKey, CachedEvaluatedBuild>;

fn package_build_cache() -> &'static std::sync::Mutex<BuildFileCacheMap> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<BuildFileCacheMap>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn build_file_cache_key(build_path: &Path) -> Option<BuildFileCacheKey> {
    let canonical = std::fs::canonicalize(build_path).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    let modified = meta.modified().ok()?;
    Some((canonical, meta.len(), modified))
}

fn loaded_files_match(stamps: &[BuildFileCacheKey]) -> bool {
    stamps
        .iter()
        .all(|stamp| build_file_cache_key(&stamp.0).as_ref() == Some(stamp))
}

fn collect_loaded_file_stamps(
    package_root: &Path,
    loaded_build_files: &[String],
) -> Option<Vec<BuildFileCacheKey>> {
    let mut stamps = Vec::with_capacity(loaded_build_files.len());
    for file in loaded_build_files {
        let path = canonical_or_join(package_root, file);
        stamps.push(build_file_cache_key(&path)?);
    }
    Some(stamps)
}

#[derive(Debug)]
pub(crate) struct LibrarySourcePlan {
    pub source_root: PathBuf,
    pub excluded_files: BTreeSet<PathBuf>,
    pub excluded_dirs: Vec<PathBuf>,
    pub exe_root_files: BTreeSet<PathBuf>,
    pub exports: Vec<PreparedExportMount>,
}

pub(crate) fn evaluate_package_build_file(
    package_root: &Path,
) -> Result<std::sync::Arc<EvaluatedPackageBuild>, PackageError> {
    let build_path = package_root.join("build.fol");
    let cache_key = build_file_cache_key(&build_path);
    if let Some(key) = cache_key.as_ref() {
        if let Ok(guard) = package_build_cache().lock() {
            if let Some(cached) = guard.get(key) {
                if loaded_files_match(&cached.loaded_file_stamps) {
                    return Ok(std::sync::Arc::clone(&cached.evaluated));
                }
            }
        }
    }
    let (executor, body) = BuildBodyExecutor::from_file(&build_path)
        .map_err(|error| {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "package dependency surface projection could not parse build '{}': {}",
                    build_path.display(),
                    error
                ),
            )
        })?
        .ok_or_else(|| {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "package dependency surface projection requires canonical build entry in '{}'",
                    build_path.display()
                ),
            )
        })?;
    let exec_output = executor.execute(&body).map_err(|error| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package dependency surface projection could not evaluate build '{}': {}",
                build_path.display(),
                error
            ),
        )
    })?;
    let plan = fol_build::evaluate_build_plan(&BuildEvaluationRequest {
        package_root: package_root.display().to_string(),
        inputs: BuildEvaluationInputs {
            working_directory: package_root.display().to_string(),
            ..BuildEvaluationInputs::default()
        },
        operations: exec_output.operations.clone(),
    })
    .map_err(|error| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package dependency surface projection could not plan build '{}': {}",
                build_path.display(),
                error
            ),
        )
    })?;
    let loaded_file_stamps =
        collect_loaded_file_stamps(package_root, &exec_output.loaded_build_files);
    let evaluated = std::sync::Arc::new(EvaluatedPackageBuild { exec_output, plan });
    if let (Some(key), Some(stamps)) = (cache_key, loaded_file_stamps) {
        if let Ok(mut guard) = package_build_cache().lock() {
            if guard.len() >= 256 {
                guard.clear();
            }
            guard.insert(
                key,
                CachedEvaluatedBuild {
                    evaluated: std::sync::Arc::clone(&evaluated),
                    loaded_file_stamps: stamps,
                },
            );
        }
    }
    Ok(evaluated)
}

fn dir_contains_fol_files(dir: &Path) -> bool {
    dir.is_dir()
        && dir
            .to_str()
            .and_then(|s| fol_stream::Source::init(s, fol_stream::SourceType::Folder).ok())
            .is_some_and(|sources| !sources.is_empty())
}

fn path_escapes_root_lexically(path: &Path) -> bool {
    let mut depth: isize = 0;
    for component in path.components() {
        match component {
            std::path::Component::ParentDir => {
                depth -= 1;
                if depth < 0 {
                    return true;
                }
            }
            std::path::Component::Normal(_) => depth += 1,
            std::path::Component::CurDir => {}
            std::path::Component::RootDir | std::path::Component::Prefix(_) => return true,
        }
    }
    false
}

fn resolve_module_root_dir(
    package_root: &Path,
    root_module: &str,
) -> Result<Option<PathBuf>, PackageError> {
    let trimmed = root_module.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let canonical_root =
        std::fs::canonicalize(package_root).unwrap_or_else(|_| package_root.to_path_buf());
    let rel_path = Path::new(trimmed);
    let candidate = canonical_root.join(rel_path);
    if let Ok(canonical_candidate) = std::fs::canonicalize(&candidate) {
        if !canonical_candidate.starts_with(&canonical_root) {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "package module root '{}' escapes package root '{}'",
                    root_module,
                    canonical_root.display()
                ),
            ));
        }
    } else if (rel_path.is_absolute() && !rel_path.starts_with(&canonical_root))
        || (!rel_path.is_absolute() && path_escapes_root_lexically(rel_path))
    {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package module root '{}' escapes package root '{}'",
                root_module,
                canonical_root.display()
            ),
        ));
    }
    let dir = if candidate.is_dir() {
        candidate
    } else if candidate.is_file() || trimmed.ends_with(".fol") {
        let Some(parent) = candidate.parent() else {
            return Ok(None);
        };
        parent.to_path_buf()
    } else {
        candidate
    };
    let Ok(canonical) = std::fs::canonicalize(&dir) else {
        return Ok(None);
    };
    if !canonical.starts_with(&canonical_root) {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package module root '{}' escapes package root '{}'",
                root_module,
                canonical_root.display()
            ),
        ));
    }
    if !canonical.is_dir() {
        return Ok(None);
    }
    Ok(Some(canonical))
}

fn common_ancestor_bounded(dirs: &[PathBuf], floor: &Path) -> PathBuf {
    let Some(mut common) = dirs.first().cloned() else {
        return floor.to_path_buf();
    };
    for dir in &dirs[1..] {
        while !dir.starts_with(&common) {
            if !common.pop() || !common.starts_with(floor) {
                return floor.to_path_buf();
            }
        }
    }
    if common.starts_with(floor) {
        common
    } else {
        floor.to_path_buf()
    }
}

fn canonical_or_join(base: &Path, rel: &str) -> PathBuf {
    let p = Path::new(rel);
    let joined = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base.join(p)
    };
    std::fs::canonicalize(&joined).unwrap_or(joined)
}

fn namespace_for_module_dir(package_name: &str, source_root: &Path, module_dir: &Path) -> String {
    let Ok(rel) = module_dir.strip_prefix(source_root) else {
        return package_name.to_string();
    };
    let mut parts = vec![package_name.to_string()];
    for comp in rel.components() {
        if let std::path::Component::Normal(os) = comp {
            if let Some(seg) = os.to_str() {
                if !seg.is_empty() {
                    parts.push(seg.to_string());
                }
            }
        }
    }
    parts.join("::")
}

pub(crate) fn resolve_library_source_plan(
    canonical_root: &Path,
    package_name: &str,
    eval: &EvaluatedPackageBuild,
) -> Result<LibrarySourcePlan, PackageError> {
    let modules_by_name: BTreeMap<&str, &str> = eval
        .exec_output
        .operations
        .iter()
        .filter_map(|op| match &op.kind {
            BuildEvaluationOperationKind::AddModule(req) => {
                Some((req.name.as_str(), req.root_module.as_str()))
            }
            _ => None,
        })
        .collect();

    let mut exported_module_pairs: Vec<(&str, PathBuf)> = Vec::new();
    for exp in eval
        .exec_output
        .dependency_exports
        .iter()
        .filter(|exp| exp.kind == fol_build::BuildRuntimeDependencyExportKind::Module)
    {
        if let Some(root_mod) = modules_by_name.get(exp.target_name.as_str()) {
            if let Some(dir) = resolve_module_root_dir(canonical_root, root_mod)? {
                exported_module_pairs.push((exp.name.as_str(), dir));
            }
        }
    }

    let canonical_src = canonical_root.join("src");
    let canonical_src_real = match std::fs::canonicalize(&canonical_src) {
        Ok(real) => {
            if !real.starts_with(canonical_root) {
                return Err(PackageError::new(
                    PackageErrorKind::InvalidInput,
                    format!(
                        "package source directory '{}' escapes package root '{}'",
                        canonical_src.display(),
                        canonical_root.display()
                    ),
                ));
            }
            Some(real)
        }
        Err(_) => None,
    };
    let src_has_fol = canonical_src_real
        .as_deref()
        .is_some_and(dir_contains_fol_files);

    let mut lib_dir: Option<PathBuf> = None;
    for op in &eval.exec_output.operations {
        let root_module = match &op.kind {
            BuildEvaluationOperationKind::AddStaticLib(req) => match &req.root_module {
                fol_build::api::BuildArtifactConfigValue::Literal(root) => Some(root.as_str()),
                _ => None,
            },
            BuildEvaluationOperationKind::AddSharedLib(req) => match &req.root_module {
                fol_build::api::BuildArtifactConfigValue::Literal(root) => Some(root.as_str()),
                _ => None,
            },
            _ => None,
        };
        if let Some(root) = root_module {
            let resolved = resolve_module_root_dir(canonical_root, root)?;
            if lib_dir.is_none() {
                lib_dir = resolved;
            }
        }
    }

    let source_root = if !exported_module_pairs.is_empty() {
        let dirs: Vec<PathBuf> = exported_module_pairs
            .iter()
            .map(|(_, d)| d.clone())
            .collect();
        let common = common_ancestor_bounded(&dirs, canonical_root);
        if let Some(ref src_dir) = canonical_src_real {
            if src_has_fol && common.starts_with(src_dir) {
                src_dir.clone()
            } else {
                common
            }
        } else {
            common
        }
    } else if let Some(lib_dir) = lib_dir {
        lib_dir
    } else if src_has_fol {
        canonical_src_real.expect("src_has_fol implies canonical_src_real")
    } else {
        canonical_root.to_path_buf()
    };

    let mut excluded_files = BTreeSet::new();
    let canonical_build = canonical_or_join(canonical_root, "build.fol");
    for file in &eval.exec_output.loaded_build_files {
        let path = canonical_or_join(canonical_root, file);
        if path != canonical_build {
            excluded_files.insert(path);
        }
    }

    let mut excluded_dirs = Vec::new();
    if source_root == canonical_root {
        let build_dir = canonical_root.join("build");
        if build_dir.is_dir() {
            excluded_dirs.push(std::fs::canonicalize(&build_dir).unwrap_or(build_dir));
        }
        let test_dir = canonical_root.join("test");
        if test_dir.is_dir() {
            excluded_dirs.push(std::fs::canonicalize(&test_dir).unwrap_or(test_dir));
        }
    }

    let mut exe_root_files = BTreeSet::new();
    for op in &eval.exec_output.operations {
        match &op.kind {
            BuildEvaluationOperationKind::AddExe(req) => {
                if let fol_build::api::BuildArtifactConfigValue::Literal(root) = &req.root_module {
                    let path = canonical_or_join(canonical_root, root);
                    if path.is_file() {
                        exe_root_files.insert(path);
                    }
                }
            }
            BuildEvaluationOperationKind::AddTest(req) => {
                if let fol_build::api::BuildArtifactConfigValue::Literal(root) = &req.root_module {
                    let path = canonical_or_join(canonical_root, root);
                    if path.is_file() {
                        excluded_files.insert(path);
                    } else if path.is_dir() {
                        excluded_dirs.push(path);
                    }
                }
            }
            _ => {}
        }
    }

    let exports = exported_module_pairs
        .into_iter()
        .map(|(export_name, dir)| {
            let source_namespace = namespace_for_module_dir(package_name, &source_root, &dir);
            let mounted_namespace_suffix = (export_name != package_name
                && !(export_name == "root" && source_namespace == package_name))
                .then(|| export_name.to_string());
            PreparedExportMount {
                source_namespace,
                mounted_namespace_suffix,
            }
        })
        .collect();

    Ok(LibrarySourcePlan {
        source_root,
        excluded_files,
        excluded_dirs,
        exe_root_files,
        exports,
    })
}

pub fn dependency_modules_from_exports(
    alias: &str,
    exports: &[PreparedExportMount],
) -> Vec<DependencyModuleSurface> {
    exports
        .iter()
        .map(|export| DependencyModuleSurface {
            name: export
                .mounted_namespace_suffix
                .as_deref()
                .unwrap_or(alias)
                .to_string(),
            source_namespace: export.source_namespace.clone(),
        })
        .collect()
}

pub fn project_dependency_surface(
    alias: &str,
    package_root: &Path,
    syntax: &ParsedPackage,
) -> Result<DependencyBuildSurface, PackageError> {
    let eval = evaluate_package_build_file(package_root)?;
    project_dependency_surface_from_eval(alias, package_root, syntax, &eval)
}

pub(crate) fn project_dependency_surface_from_eval(
    alias: &str,
    package_root: &Path,
    syntax: &ParsedPackage,
    eval: &EvaluatedPackageBuild,
) -> Result<DependencyBuildSurface, PackageError> {
    let build_path = package_root.join("build.fol");
    let exec_output = &eval.exec_output;
    let plan = &eval.plan;

    let mut source_roots = syntax
        .source_units
        .iter()
        .filter(|unit| unit.kind == ParsedSourceUnitKind::Ordinary)
        .map(|unit| {
            let relative_path = std::path::Path::new(&unit.path)
                .parent()
                .map(|parent| {
                    let rendered = parent.to_string_lossy().to_string();
                    if rendered.is_empty() {
                        ".".to_string()
                    } else {
                        rendered
                    }
                })
                .unwrap_or_else(|| ".".to_string());
            DependencySourceRootSurface {
                namespace_prefix: alias.to_string(),
                relative_path,
            }
        })
        .collect::<Vec<_>>();
    source_roots.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    source_roots.dedup_by(|left, right| left.relative_path == right.relative_path);

    let mut projected_modules = exec_output
        .operations
        .iter()
        .filter_map(|operation| match &operation.kind {
            BuildEvaluationOperationKind::AddModule(request) => Some(DependencyModuleSurface {
                name: request.name.clone(),
                source_namespace: request.root_module.clone(),
            }),
            _ => None,
        })
        .collect::<Vec<_>>();
    projected_modules.sort_by(|left, right| left.name.cmp(&right.name));
    projected_modules.dedup_by(|left, right| left.name == right.name);

    let provenance = fol_build::plan::ResolvedProvenance::default();
    let mut projected_artifacts =
        fol_build::plan::resolve_graph_artifacts(&plan.graph, &provenance)
            .into_iter()
            .map(|artifact| DependencyArtifactSurface {
                artifact_kind: match artifact.kind {
                    fol_build::plan::ResolvedArtifactKind::Executable => "exe".to_string(),
                    fol_build::plan::ResolvedArtifactKind::StaticLibrary => {
                        "static-lib".to_string()
                    }
                    fol_build::plan::ResolvedArtifactKind::SharedLibrary => {
                        "shared-lib".to_string()
                    }
                    fol_build::plan::ResolvedArtifactKind::TestExecutable => "test".to_string(),
                    fol_build::plan::ResolvedArtifactKind::Object => "object".to_string(),
                },
                fol_model: artifact.fol_model.as_str().to_string(),
                name: artifact.name,
            })
            .collect::<Vec<_>>();
    projected_artifacts.sort_by(|left, right| left.name.cmp(&right.name));
    projected_artifacts.dedup_by(|left, right| left.name == right.name);

    let mut projected_steps = fol_build::project_graph_steps(&plan.graph)
        .into_iter()
        .map(|step| DependencyStepSurface {
            step_kind: step
                .default_kind
                .map(|kind| kind.as_str().to_string())
                .unwrap_or_else(|| "custom".to_string()),
            name: step.name,
        })
        .collect::<Vec<_>>();
    projected_steps.sort_by(|left, right| left.name.cmp(&right.name));
    projected_steps.dedup_by(|left, right| left.name == right.name);

    let mut projected_generated_outputs = exec_output
        .generated_files
        .iter()
        .map(|generated| DependencyGeneratedOutputSurface {
            name: generated.name.clone(),
            relative_path: generated.relative_path.clone(),
        })
        .collect::<Vec<_>>();
    projected_generated_outputs.sort_by(|left, right| left.name.cmp(&right.name));
    projected_generated_outputs.dedup_by(|left, right| left.name == right.name);

    let modules = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Module)
    {
        let projected = projected_modules
            .into_iter()
            .map(|module| (module.name.clone(), module))
            .collect::<std::collections::BTreeMap<_, _>>();
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Module)
            .map(|export| {
                let module = projected.get(&export.target_name).ok_or_else(|| {
                    PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "package dependency surface projection could not resolve exported module '{}' from '{}'",
                            export.target_name,
                            build_path.display()
                        ),
                    )
                })?;
                Ok(DependencyModuleSurface {
                    name: export.name.clone(),
                    source_namespace: module.source_namespace.clone(),
                })
            })
            .collect::<Result<Vec<_>, PackageError>>()?
    } else {
        Vec::new()
    };

    let artifacts = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Artifact)
    {
        let projected = projected_artifacts
            .into_iter()
            .map(|artifact| (artifact.name.clone(), artifact))
            .collect::<std::collections::BTreeMap<_, _>>();
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Artifact)
            .map(|export| {
                let artifact = projected.get(&export.target_name).ok_or_else(|| {
                    PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "package dependency surface projection could not resolve exported artifact '{}' from '{}'",
                            export.target_name,
                            build_path.display()
                        ),
                    )
                })?;
                Ok(DependencyArtifactSurface {
                    name: export.name.clone(),
                    artifact_kind: artifact.artifact_kind.clone(),
                    fol_model: artifact.fol_model.clone(),
                })
            })
            .collect::<Result<Vec<_>, PackageError>>()?
    } else {
        Vec::new()
    };

    let steps = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Step)
    {
        let projected = projected_steps
            .into_iter()
            .map(|step| (step.name.clone(), step))
            .collect::<std::collections::BTreeMap<_, _>>();
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Step)
            .map(|export| {
                let step = projected.get(&export.target_name).ok_or_else(|| {
                    PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "package dependency surface projection could not resolve exported step '{}' from '{}'",
                            export.target_name,
                            build_path.display()
                        ),
                    )
                })?;
                Ok(DependencyStepSurface {
                    name: export.name.clone(),
                    step_kind: step.step_kind.clone(),
                })
            })
            .collect::<Result<Vec<_>, PackageError>>()?
    } else {
        Vec::new()
    };

    let generated_outputs = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::GeneratedOutput)
    {
        let projected = projected_generated_outputs
            .iter()
            .map(|output| (output.name.clone(), output))
            .collect::<std::collections::BTreeMap<_, _>>();
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| {
                export.kind == fol_build::BuildRuntimeDependencyExportKind::GeneratedOutput
            })
            .map(|export| {
                let output = projected.get(&export.target_name).ok_or_else(|| {
                    PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "package dependency surface projection could not resolve exported output '{}' from '{}'",
                            export.target_name,
                            build_path.display()
                        ),
                    )
                })?;
                Ok(DependencyGeneratedOutputSurface {
                    name: export.name.clone(),
                    relative_path: output.relative_path.clone(),
                })
            })
            .collect::<Result<Vec<_>, PackageError>>()?
    } else {
        Vec::new()
    };

    let files = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::File)
    {
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::File)
            .map(|export| DependencyFileSurface {
                name: export.name.clone(),
                relative_path: export.target_name.clone(),
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    let dirs = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Dir)
    {
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Dir)
            .map(|export| DependencyDirSurface {
                name: export.name.clone(),
                relative_path: export.target_name.clone(),
            })
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };

    let paths = if exec_output
        .dependency_exports
        .iter()
        .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Path)
    {
        let projected = projected_generated_outputs
            .iter()
            .map(|output| (output.name.clone(), output))
            .collect::<std::collections::BTreeMap<_, _>>();
        exec_output
            .dependency_exports
            .iter()
            .filter(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Path)
            .map(|export| {
                let path = projected.get(&export.target_name).ok_or_else(|| {
                    PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "package dependency surface projection could not resolve exported path '{}' from '{}'",
                            export.target_name,
                            build_path.display()
                        ),
                    )
                })?;
                Ok(DependencyPathSurface {
                    name: export.name.clone(),
                    relative_path: path.relative_path.clone(),
                })
            })
            .collect::<Result<Vec<_>, PackageError>>()?
    } else {
        Vec::new()
    };

    Ok(DependencyBuildSurface {
        alias: alias.to_string(),
        exposure: DependencyBuildExposure {
            modules_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Module),
            artifacts_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Artifact),
            steps_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Step),
            files_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::File),
            dirs_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Dir),
            paths_explicit: exec_output
                .dependency_exports
                .iter()
                .any(|export| export.kind == fol_build::BuildRuntimeDependencyExportKind::Path),
            generated_outputs_explicit: exec_output.dependency_exports.iter().any(|export| {
                export.kind == fol_build::BuildRuntimeDependencyExportKind::GeneratedOutput
            }),
        },
        modules,
        source_roots,
        artifacts,
        steps,
        files,
        dirs,
        paths,
        generated_outputs,
    })
}

#[cfg(test)]
mod tests {
    use super::{
        dependency_modules_from_exports, project_dependency_surface, DependencyBuildExposure,
    };
    use crate::PreparedExportMount;
    use fol_parser::ast::AstParser;
    use fol_stream::FileStream;
    use std::fs;

    fn unique_temp_root(label: &str) -> fol_testkit::TempFixture {
        fol_testkit::TempFixture::new(&format!("fol_pkg_dep_surface_{label}"))
    }

    #[test]
    fn dependency_module_bridge_projects_prepared_exports_into_module_surfaces() {
        let modules = dependency_modules_from_exports(
            "json",
            &[
                PreparedExportMount {
                    source_namespace: "json::src".to_string(),
                    mounted_namespace_suffix: None,
                },
                PreparedExportMount {
                    source_namespace: "json::src::codec".to_string(),
                    mounted_namespace_suffix: Some("codec".to_string()),
                },
            ],
        );

        assert_eq!(modules.len(), 2);
        assert_eq!(modules[0].name, "json");
        assert_eq!(modules[0].source_namespace, "json::src");
        assert_eq!(modules[1].name, "codec");
        assert_eq!(modules[1].source_namespace, "json::src::codec");
    }

    #[test]
    fn projected_dependency_surface_keeps_source_import_roots_without_build_exports() {
        let root = unique_temp_root("projected_surface");
        fs::create_dir_all(root.join("src/root")).expect("fixture root should exist");
        fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"json\", version = \"1.0.0\" });\n",
                "    var graph = build.graph();\n",
                "    var codec = graph.add_module({ name = \"codec\", root = \"src/root/codec.fol\" });\n",
                "    var app = graph.add_exe({ name = \"json\", root = \"src/root/main.fol\" });\n",
                "    var schema = graph.write_file({ name = \"schema\", path = \"gen/schema.fol\", contents = \"ok\" });\n",
                "    var docs = graph.step(\"docs\");\n",
                "    graph.install(app);\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("build fixture should be written");
        fs::write(
            root.join("src/root/main.fol"),
            "var[exp] answer: int = 42;\n",
        )
        .expect("source fixture should be written");
        fs::write(
            root.join("src/root/codec.fol"),
            "var[exp] codec: int = 7;\n",
        )
        .expect("module fixture should be written");

        let mut stream = FileStream::from_folder(root.to_str().expect("temp path should be utf-8"))
            .expect("folder stream should open");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("package syntax should parse");

        let surface =
            project_dependency_surface("json", &root, &syntax).expect("surface should project");

        assert_eq!(surface.alias, "json");
        assert_eq!(surface.exposure, DependencyBuildExposure::default());
        // The projected source-root path is derived from the parsed source
        // unit path, which is absolute here; assert it resolves to src/root.
        assert_eq!(surface.source_roots.len(), 1);
        assert!(
            std::path::Path::new(surface.source_roots[0].relative_path.as_str())
                .ends_with("src/root"),
            "source root should resolve to src/root, got {}",
            surface.source_roots[0].relative_path
        );
        assert!(surface.modules.is_empty());
        assert!(surface.artifacts.is_empty());
        assert!(surface.steps.is_empty());
        assert!(surface.generated_outputs.is_empty());

        fs::remove_dir_all(&root).expect("fixture root should be removable");
    }

    #[test]
    fn projected_dependency_surface_prefers_explicit_exports_when_declared() {
        let root = unique_temp_root("explicit_surface");
        fs::create_dir_all(root.join("src")).expect("fixture root should exist");
        fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"json\", version = \"1.0.0\" });\n",
                "    var graph = build.graph();\n",
                "    var codec = graph.add_module({ name = \"codec\", root = \"src/codec.fol\" });\n",
                "    var app = graph.add_static_lib({ name = \"json\", root = \"src/main.fol\" });\n",
                "    var schema = graph.write_file({ name = \"schema\", path = \"gen/schema.fol\", contents = \"ok\" });\n",
                "    var config = graph.file_from_root(\"config/defaults.toml\");\n",
                "    var assets = graph.dir_from_root(\"assets\");\n",
                "    var docs = graph.step(\"docs\");\n",
                "    build.export_module({ name = \"api\", module = codec });\n",
                "    build.export_artifact({ name = \"runtime\", artifact = app });\n",
                "    build.export_step({ name = \"check\", step = docs });\n",
                "    build.export_file({ name = \"defaults\", file = config });\n",
                "    build.export_dir({ name = \"public\", dir = assets });\n",
                "    build.export_path({ name = \"schema-path\", path = schema });\n",
                "    build.export_output({ name = \"schema-api\", output = schema });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("build fixture should be written");
        fs::create_dir_all(root.join("config")).expect("config fixture root should exist");
        fs::create_dir_all(root.join("assets")).expect("assets fixture root should exist");
        fs::write(root.join("src/main.fol"), "var[exp] answer: int = 42;\n")
            .expect("source fixture should be written");
        fs::write(root.join("src/codec.fol"), "var[exp] codec: int = 7;\n")
            .expect("module fixture should be written");
        fs::write(root.join("config/defaults.toml"), "ok = true\n")
            .expect("file fixture should be written");
        fs::write(root.join("assets/logo.txt"), "logo\n").expect("dir fixture should be written");

        let mut stream = FileStream::from_folder(root.to_str().expect("temp path should be utf-8"))
            .expect("folder stream should open");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("package syntax should parse");

        let surface =
            project_dependency_surface("json", &root, &syntax).expect("surface should project");

        assert!(surface.exposure.modules_explicit);
        assert!(surface.exposure.artifacts_explicit);
        assert!(surface.exposure.steps_explicit);
        assert!(surface.exposure.files_explicit);
        assert!(surface.exposure.dirs_explicit);
        assert!(surface.exposure.paths_explicit);
        assert!(surface.exposure.generated_outputs_explicit);
        assert_eq!(
            surface
                .modules
                .iter()
                .map(|module| module.name.as_str())
                .collect::<Vec<_>>(),
            vec!["api"]
        );
        assert_eq!(
            surface
                .artifacts
                .iter()
                .map(|artifact| artifact.name.as_str())
                .collect::<Vec<_>>(),
            vec!["runtime"]
        );
        assert_eq!(
            surface
                .steps
                .iter()
                .map(|step| step.name.as_str())
                .collect::<Vec<_>>(),
            vec!["check"]
        );
        assert_eq!(
            surface
                .files
                .iter()
                .map(|file| file.name.as_str())
                .collect::<Vec<_>>(),
            vec!["defaults"]
        );
        assert_eq!(
            surface
                .dirs
                .iter()
                .map(|dir| dir.name.as_str())
                .collect::<Vec<_>>(),
            vec!["public"]
        );
        assert_eq!(
            surface
                .paths
                .iter()
                .map(|path| path.name.as_str())
                .collect::<Vec<_>>(),
            vec!["schema-path"]
        );
        assert_eq!(
            surface
                .generated_outputs
                .iter()
                .map(|output| output.name.as_str())
                .collect::<Vec<_>>(),
            vec!["schema-api"]
        );
        assert_eq!(surface.source_roots.len(), 1);
        assert!(
            std::path::Path::new(surface.source_roots[0].relative_path.as_str()).ends_with("src"),
            "source root should resolve to src, got {}",
            surface.source_roots[0].relative_path
        );

        fs::remove_dir_all(&root).expect("fixture root should be removable");
    }

    #[test]
    fn projected_dependency_surface_keeps_source_roots_even_when_build_exports_are_empty() {
        let root = unique_temp_root("source_imports_without_build_exports");
        fs::create_dir_all(root.join("src/root")).expect("fixture root should exist");
        fs::write(
            root.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"json\", version = \"1.0.0\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("build fixture should be written");
        fs::write(
            root.join("src/root/main.fol"),
            "var[exp] answer: int = 42;\n",
        )
        .expect("source fixture should be written");

        let mut stream = FileStream::from_folder(root.to_str().expect("temp path should be utf-8"))
            .expect("folder stream should open");
        let mut lexer = fol_lexer::lexer::stage3::Elements::init(&mut stream);
        let mut parser = AstParser::new();
        let syntax = parser
            .parse_package(&mut lexer)
            .expect("package syntax should parse");

        let surface =
            project_dependency_surface("json", &root, &syntax).expect("surface should project");

        assert_eq!(surface.source_roots.len(), 1);
        assert!(
            std::path::Path::new(surface.source_roots[0].relative_path.as_str())
                .ends_with("src/root"),
            "source root should resolve to src/root, got {}",
            surface.source_roots[0].relative_path
        );
        assert!(surface.modules.is_empty());
        assert!(surface.artifacts.is_empty());
        assert!(surface.steps.is_empty());
        assert!(surface.generated_outputs.is_empty());

        fs::remove_dir_all(&root).expect("fixture root should be removable");
    }

    #[test]
    fn resolve_module_root_dir_rejects_paths_escaping_package_root() {
        let parent = unique_temp_root("module_root_escape");
        let pkg = parent.join("pkg");
        let outside = parent.join("outside");
        fs::create_dir_all(pkg.join("src")).expect("create pkg/src");
        fs::create_dir_all(&outside).expect("create outside");

        assert!(super::resolve_module_root_dir(&pkg, "src")
            .expect("in-root src should succeed")
            .is_some());
        assert!(super::resolve_module_root_dir(&pkg, "../outside").is_err());
        assert!(super::resolve_module_root_dir(&pkg, "../missing_outside").is_err());
        fs::remove_dir_all(&parent).ok();
    }

    #[cfg(unix)]
    #[test]
    fn resolve_library_source_plan_rejects_symlinked_src_and_escaping_root_module() {
        use std::os::unix::fs::symlink;

        let parent = unique_temp_root("source_plan_escape");
        let outside = parent.join("outside");
        fs::create_dir_all(&outside).expect("create outside");
        fs::write(outside.join("secret.fol"), "var[exp] s: int = 1;\n").expect("write outside");

        let symlink_pkg = parent.join("symlink_pkg");
        fs::create_dir_all(&symlink_pkg).expect("create symlink_pkg");
        symlink(&outside, symlink_pkg.join("src")).expect("symlink src -> outside");
        fs::write(
            symlink_pkg.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var b = .build();\n",
                "    b.meta({ name = \"sym\", version = \"0.1.0\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("write build.fol");

        let canonical_symlink_pkg = fs::canonicalize(&symlink_pkg).expect("canonicalize pkg");
        let eval = super::evaluate_package_build_file(&canonical_symlink_pkg).expect("eval build");
        let err = super::resolve_library_source_plan(&canonical_symlink_pkg, "sym", &eval)
            .expect_err("symlinked src outside package root must error");
        assert!(err.message().contains("escapes package root"));

        let escape_mod_pkg = parent.join("escape_mod_pkg");
        fs::create_dir_all(escape_mod_pkg.join("src")).expect("create escape_mod_pkg/src");
        fs::write(
            escape_mod_pkg.join("src/lib.fol"),
            "var[exp] ok: int = 1;\n",
        )
        .expect("write local lib");
        fs::write(
            escape_mod_pkg.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var b = .build();\n",
                "    b.meta({ name = \"esc\", version = \"0.1.0\" });\n",
                "    var g = b.graph();\n",
                "    g.add_static_lib({ name = \"esc\", root = \"../outside/secret.fol\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("write escape build.fol");

        let canonical_escape_pkg = fs::canonicalize(&escape_mod_pkg).expect("canonicalize pkg");
        let eval_escape =
            super::evaluate_package_build_file(&canonical_escape_pkg).expect("eval build");
        let mod_err =
            super::resolve_library_source_plan(&canonical_escape_pkg, "esc", &eval_escape)
                .expect_err("escaping root_module must error instead of falling back");
        assert!(mod_err.message().contains("escapes package root"));

        fs::remove_dir_all(&parent).ok();
    }

    #[test]
    fn evaluate_package_build_file_invalidates_cache_when_loaded_subfile_changes() {
        let root = unique_temp_root("cache_invalidation_loaded_file");
        fs::create_dir_all(root.join("build")).expect("create build dir");
        fs::create_dir_all(root.join("src")).expect("create src dir");
        fs::write(root.join("src/lib.fol"), "var[exp] a: int = 1;\n").expect("write lib");
        fs::write(
            root.join("build/helper.fol"),
            concat!(
                "pro[] add_mods(): non = {\n",
                "    var graph = .build().graph();\n",
                "    graph.add_module({ name = \"m1\", root = \"src/lib.fol\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("write helper");
        fs::write(
            root.join("build.fol"),
            concat!(
                "use helper: loc = { \"build/helper\" };\n",
                "pro[] build(): non = {\n",
                "    var b = .build();\n",
                "    b.meta({ name = \"cache_demo\", version = \"0.1.0\" });\n",
                "    helper::add_mods();\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("write build.fol");

        let first = super::evaluate_package_build_file(&root).expect("first eval");
        let first_names: Vec<_> = first
            .exec_output
            .operations
            .iter()
            .filter_map(|op| match &op.kind {
                crate::BuildEvaluationOperationKind::AddModule(req) => Some(req.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(first_names, vec!["m1"]);

        fs::write(
            root.join("build/helper.fol"),
            concat!(
                "pro[] add_mods(): non = {\n",
                "    var graph = .build().graph();\n",
                "    graph.add_module({ name = \"m2_updated\", root = \"src/lib.fol\" });\n",
                "    return;\n",
                "};\n",
            ),
        )
        .expect("rewrite helper");

        let second = super::evaluate_package_build_file(&root).expect("second eval");
        let second_names: Vec<_> = second
            .exec_output
            .operations
            .iter()
            .filter_map(|op| match &op.kind {
                crate::BuildEvaluationOperationKind::AddModule(req) => Some(req.name.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(second_names, vec!["m2_updated"]);
        fs::remove_dir_all(&root).ok();
    }
}
