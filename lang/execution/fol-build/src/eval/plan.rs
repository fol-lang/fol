use super::capabilities::{canonical_graph_construction_capabilities, BuildEvaluationBoundary};
use super::error::{
    evaluation_api_error, evaluation_error, evaluation_invalid_input, BuildEvaluationError,
    BuildEvaluationErrorKind,
};
use super::types::{
    BuildEvaluationOperationKind, BuildEvaluationRequest, BuildEvaluationResult,
    BuildEvaluationRunArgKind,
};
use crate::api::BuildApi;
use crate::api::{BuildArtifactConfigValue, BuildArtifactHandle};
use crate::graph::{BuildArtifactKind, BuildArtifactRef};
use crate::option::{
    BuildOptimizeMode, BuildOptionDeclaration, BuildOptionDeclarationSet, ResolvedBuildOptionSet,
    StandardOptimizeDeclaration, StandardTargetDeclaration, UserOptionDeclaration,
};
use std::collections::BTreeMap;

/// The artifacts declared so far. Two kinds may share a name.
#[derive(Default)]
struct DeclaredArtifacts(Vec<(BuildArtifactKind, String, BuildArtifactHandle)>);

impl DeclaredArtifacts {
    fn add(&mut self, kind: BuildArtifactKind, name: &str, handle: BuildArtifactHandle) {
        self.0.push((kind, name.to_string(), handle));
    }

    /// The one artifact that `wanted` means. `unknown` and `place` word the
    /// error for a name nothing declares.
    fn find(
        &self,
        wanted: &BuildArtifactRef,
        unknown: &str,
        place: &str,
        origin: &Option<fol_parser::ast::SyntaxOrigin>,
    ) -> Result<BuildArtifactHandle, BuildEvaluationError> {
        let found = self
            .0
            .iter()
            .filter(|(kind, name, _)| wanted.matches(*kind, name))
            .collect::<Vec<_>>();
        match found.as_slice() {
            [(_, _, handle)] => Ok(handle.clone()),
            [] => Err(evaluation_invalid_input(
                format!("{unknown} '{wanted}'{place}"),
                origin.clone(),
            )),
            several => {
                let kinds = several
                    .iter()
                    .map(|(kind, _, _)| match kind {
                        BuildArtifactKind::Executable | BuildArtifactKind::Object => {
                            format!("an {}", kind.label())
                        }
                        _ => format!("a {}", kind.label()),
                    })
                    .collect::<Vec<_>>()
                    .join(" and ");
                Err(evaluation_invalid_input(
                    format!("'{wanted}' names {kinds}{place}; pass the artifact itself instead of its name"),
                    origin.clone(),
                ))
            }
        }
    }
}

fn parse_dependency_module_identity(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("dep::")?;
    let (alias, rest) = rest.split_once("::module::")?;
    Some((alias, rest))
}

fn parse_dependency_output_identity(name: &str) -> Option<(&str, &str, &str)> {
    let rest = name.strip_prefix("dep::")?;
    for kind in ["generated", "path"] {
        let marker = format!("::{kind}::");
        if let Some((alias, query_name)) = rest.split_once(marker.as_str()) {
            return Some((alias, kind, query_name));
        }
    }
    None
}

fn resolve_build_options(
    request: &BuildEvaluationRequest,
) -> Result<(BuildOptionDeclarationSet, ResolvedBuildOptionSet), BuildEvaluationError> {
    let mut declarations = BuildOptionDeclarationSet::new();
    for operation in &request.operations {
        let declaration = match &operation.kind {
            BuildEvaluationOperationKind::StandardTarget(value) => {
                let default = match value.default.as_deref() {
                    Some(raw) => fol_types::ResolvedTarget::resolve(raw),
                    None => fol_types::ResolvedTarget::host(),
                }
                .map(Some)
                .map_err(|error| {
                    evaluation_invalid_input(error.to_string(), operation.origin.clone())
                })?;
                Some(BuildOptionDeclaration::StandardTarget(
                    StandardTargetDeclaration {
                        name: value.name.clone(),
                        default,
                    },
                ))
            }
            BuildEvaluationOperationKind::StandardOptimize(value) => {
                let default = match value.default.as_deref() {
                    Some(raw) => Some(BuildOptimizeMode::parse(raw).ok_or_else(|| {
                        evaluation_invalid_input(
                            format!("unsupported default optimize mode '{raw}'"),
                            operation.origin.clone(),
                        )
                    })?),
                    None => Some(BuildOptimizeMode::Debug),
                };
                Some(BuildOptionDeclaration::StandardOptimize(
                    StandardOptimizeDeclaration {
                        name: value.name.clone(),
                        default,
                    },
                ))
            }
            BuildEvaluationOperationKind::Option(value) => {
                if matches!(
                    value.kind,
                    crate::graph::BuildOptionKind::Target | crate::graph::BuildOptionKind::Optimize
                ) {
                    return Err(evaluation_invalid_input(
                        format!(
                            "build option '{}' must use standard_target or standard_optimize for its declared kind",
                            value.name
                        ),
                        operation.origin.clone(),
                    ));
                }
                Some(BuildOptionDeclaration::User(UserOptionDeclaration {
                    name: value.name.clone(),
                    kind: value.kind,
                    default: value.default.clone(),
                    help: None,
                }))
            }
            _ => None,
        };
        let Some(declaration) = declaration else {
            continue;
        };
        if declarations.find(declaration.name()).is_some() {
            return Err(evaluation_invalid_input(
                format!(
                    "build option '{}' is declared more than once",
                    declaration.name()
                ),
                operation.origin.clone(),
            ));
        }
        declarations.add(declaration);
    }

    let mut resolved = ResolvedBuildOptionSet::new();
    for declaration in declarations.declarations() {
        if let Some(default) = declaration.default_raw_value() {
            resolved.insert(declaration.name(), default);
        }
    }
    for (name, raw_value) in &request.inputs.options {
        let declaration = declarations.find(name).ok_or_else(|| {
            evaluation_invalid_input(format!("unknown build option override '{name}'"), None)
        })?;
        let coerced = declaration.coerce_raw_value(raw_value).ok_or_else(|| {
            evaluation_invalid_input(
                format!("build option '{name}' cannot coerce value '{raw_value}'"),
                None,
            )
        })?;
        resolved.insert(name, coerced);
    }
    if let Some(target) = &request.inputs.target {
        let name = declarations
            .declarations()
            .iter()
            .find_map(|declaration| match declaration {
                BuildOptionDeclaration::StandardTarget(value) => Some(value.name.as_str()),
                _ => None,
            })
            .unwrap_or("target");
        resolved.insert(name, target.render());
    }
    if let Some(optimize) = request.inputs.optimize {
        let name = declarations
            .declarations()
            .iter()
            .find_map(|declaration| match declaration {
                BuildOptionDeclaration::StandardOptimize(value) => Some(value.name.as_str()),
                _ => None,
            })
            .unwrap_or("optimize");
        resolved.insert(name, optimize.as_str());
    }
    Ok((declarations, resolved))
}

fn resolved_artifact_value(
    value: &BuildArtifactConfigValue,
    field: &str,
    allowed_kinds: &[crate::graph::BuildOptionKind],
    declarations: &BuildOptionDeclarationSet,
    options: &ResolvedBuildOptionSet,
    origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<String, BuildEvaluationError> {
    if let BuildArtifactConfigValue::OptionRef { name, kind } = value {
        if !allowed_kinds.contains(kind) {
            return Err(evaluation_invalid_input(
                format!(
                    "artifact {field} cannot use option '{name}' of kind {:?}",
                    kind
                ),
                origin,
            ));
        }
        let declaration = declarations.find(name).ok_or_else(|| {
            evaluation_invalid_input(
                format!("artifact {field} references undeclared option '{name}'"),
                origin.clone(),
            )
        })?;
        let declared_kind = match declaration {
            BuildOptionDeclaration::StandardTarget(_) => crate::graph::BuildOptionKind::Target,
            BuildOptionDeclaration::StandardOptimize(_) => crate::graph::BuildOptionKind::Optimize,
            BuildOptionDeclaration::User(value) => value.kind,
        };
        if declared_kind != *kind {
            return Err(evaluation_invalid_input(
                format!(
                    "artifact {field} option '{name}' was declared as {:?}, not {:?}",
                    declared_kind, kind
                ),
                origin,
            ));
        }
    }
    value.resolve(options).ok_or_else(|| {
        evaluation_invalid_input(
            format!(
                "artifact {field} requires resolved option '{}'",
                value.placeholder_string()
            ),
            origin,
        )
    })
}

/// A C import's `target` as the triple it names.
///
/// A target option handle follows the selected target, exactly as an
/// artifact's does; a literal names the one target the provider is for.
fn resolve_c_import_target(
    declared: &str,
    request: &BuildEvaluationRequest,
    declarations: &BuildOptionDeclarationSet,
    options: &ResolvedBuildOptionSet,
    origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<String, BuildEvaluationError> {
    let is_target_option = match declarations.find(declared) {
        Some(BuildOptionDeclaration::StandardTarget(_)) => true,
        Some(BuildOptionDeclaration::User(option)) => {
            option.kind == crate::graph::BuildOptionKind::Target
        }
        _ => false,
    };
    let raw = match (&request.inputs.target, is_target_option) {
        (Some(selected), true) => return Ok(selected.as_str().to_string()),
        (None, true) => resolved_artifact_value(
            &BuildArtifactConfigValue::OptionRef {
                name: declared.to_string(),
                kind: crate::graph::BuildOptionKind::Target,
            },
            "target",
            &[crate::graph::BuildOptionKind::Target],
            declarations,
            options,
            origin.clone(),
        )?,
        (_, false) => declared.to_string(),
    };
    fol_types::ResolvedTarget::resolve(&raw)
        .map(|target| target.as_str().to_string())
        .map_err(|error| {
            evaluation_invalid_input(format!("C import target '{raw}': {error}"), origin)
        })
}

fn resolve_artifact_fields(
    root: &BuildArtifactConfigValue,
    target: Option<&BuildArtifactConfigValue>,
    optimize: Option<&BuildArtifactConfigValue>,
    request: &BuildEvaluationRequest,
    declarations: &BuildOptionDeclarationSet,
    options: &ResolvedBuildOptionSet,
    origin: Option<fol_parser::ast::SyntaxOrigin>,
) -> Result<
    (
        BuildArtifactConfigValue,
        BuildArtifactConfigValue,
        BuildArtifactConfigValue,
    ),
    BuildEvaluationError,
> {
    let root = resolved_artifact_value(
        root,
        "root",
        &[
            crate::graph::BuildOptionKind::Path,
            crate::graph::BuildOptionKind::String,
        ],
        declarations,
        options,
        origin.clone(),
    )?;
    if root.trim().is_empty() {
        return Err(evaluation_invalid_input(
            "artifact root must not be empty",
            origin,
        ));
    }

    let (target, _target_source) = if let Some(target) = &request.inputs.target {
        (target.clone(), TargetSource::CommandLine)
    } else if let Some(target) = target {
        let raw = resolved_artifact_value(
            target,
            "target",
            &[crate::graph::BuildOptionKind::Target],
            declarations,
            options,
            origin.clone(),
        )?;
        let resolved = fol_types::ResolvedTarget::resolve(&raw)
            .map_err(|error| evaluation_invalid_input(error.to_string(), origin.clone()))?;
        (resolved, TargetSource::Artifact)
    } else {
        let host = fol_types::ResolvedTarget::host()
            .map_err(|error| evaluation_invalid_input(error.to_string(), origin.clone()))?;
        (host, TargetSource::Host)
    };
    let optimize = if let Some(optimize) = request.inputs.optimize {
        optimize
    } else if let Some(optimize) = optimize {
        let raw = resolved_artifact_value(
            optimize,
            "optimize",
            &[crate::graph::BuildOptionKind::Optimize],
            declarations,
            options,
            origin.clone(),
        )?;
        BuildOptimizeMode::parse(&raw).ok_or_else(|| {
            evaluation_invalid_input(
                format!("unsupported artifact optimize mode '{raw}'"),
                origin.clone(),
            )
        })?
    } else {
        BuildOptimizeMode::Debug
    };

    Ok((
        BuildArtifactConfigValue::Literal(root),
        BuildArtifactConfigValue::Literal(target.render()),
        BuildArtifactConfigValue::Literal(optimize.as_str().to_string()),
    ))
}

pub fn evaluate_build_plan(
    request: &BuildEvaluationRequest,
) -> Result<BuildEvaluationResult, BuildEvaluationError> {
    let mut step_names = BTreeMap::new();
    let mut declared = DeclaredArtifacts::default();
    let mut module_names: BTreeMap<String, crate::graph::BuildModuleId> = BTreeMap::new();
    let mut generated_names: BTreeMap<String, crate::graph::BuildGeneratedFileId> = BTreeMap::new();
    let mut dependency_requests = Vec::new();
    let (option_declarations, resolved_options) = resolve_build_options(request)?;
    let mut graph = crate::graph::BuildGraph::new();
    let mut api = BuildApi::with_install_prefix(&mut graph, request.inputs.install_prefix.clone());

    for operation in &request.operations {
        match &operation.kind {
            BuildEvaluationOperationKind::StandardTarget(operation_request) => {
                api.standard_target(operation_request.clone());
            }
            BuildEvaluationOperationKind::StandardOptimize(operation_request) => {
                api.standard_optimize(operation_request.clone());
            }
            BuildEvaluationOperationKind::Option(operation_request) => {
                api.option(operation_request.clone());
            }
            BuildEvaluationOperationKind::AddExe(operation_request) => {
                let (root_module, target, optimize) = resolve_artifact_fields(
                    &operation_request.root_module,
                    operation_request.target.as_ref(),
                    operation_request.optimize.as_ref(),
                    request,
                    &option_declarations,
                    &resolved_options,
                    operation.origin.clone(),
                )?;
                let handle = api
                    .add_exe(crate::api::ExecutableRequest {
                        name: operation_request.name.clone(),
                        root_module,
                        fol_model: operation_request.fol_model,
                        target: Some(target),
                        optimize: Some(optimize),
                        board: operation_request.board,
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                declared.add(
                    BuildArtifactKind::Executable,
                    &operation_request.name,
                    handle,
                );
            }
            BuildEvaluationOperationKind::AddStaticLib(operation_request) => {
                let (root_module, target, optimize) = resolve_artifact_fields(
                    &operation_request.root_module,
                    operation_request.target.as_ref(),
                    operation_request.optimize.as_ref(),
                    request,
                    &option_declarations,
                    &resolved_options,
                    operation.origin.clone(),
                )?;
                let handle = api
                    .add_static_lib(crate::api::StaticLibraryRequest {
                        name: operation_request.name.clone(),
                        root_module,
                        fol_model: operation_request.fol_model,
                        target: Some(target),
                        optimize: Some(optimize),
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                declared.add(
                    BuildArtifactKind::StaticLibrary,
                    &operation_request.name,
                    handle,
                );
            }
            BuildEvaluationOperationKind::AddSharedLib(operation_request) => {
                let (root_module, target, optimize) = resolve_artifact_fields(
                    &operation_request.root_module,
                    operation_request.target.as_ref(),
                    operation_request.optimize.as_ref(),
                    request,
                    &option_declarations,
                    &resolved_options,
                    operation.origin.clone(),
                )?;
                let handle = api
                    .add_shared_lib(crate::api::SharedLibraryRequest {
                        name: operation_request.name.clone(),
                        root_module,
                        fol_model: operation_request.fol_model,
                        target: Some(target),
                        optimize: Some(optimize),
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                declared.add(
                    BuildArtifactKind::SharedLibrary,
                    &operation_request.name,
                    handle,
                );
            }
            BuildEvaluationOperationKind::AddTest(operation_request) => {
                let (root_module, target, optimize) = resolve_artifact_fields(
                    &operation_request.root_module,
                    operation_request.target.as_ref(),
                    operation_request.optimize.as_ref(),
                    request,
                    &option_declarations,
                    &resolved_options,
                    operation.origin.clone(),
                )?;
                let handle = api
                    .add_test(crate::api::TestArtifactRequest {
                        name: operation_request.name.clone(),
                        root_module,
                        fol_model: operation_request.fol_model,
                        target: Some(target),
                        optimize: Some(optimize),
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                declared.add(BuildArtifactKind::Test, &operation_request.name, handle);
            }
            BuildEvaluationOperationKind::Step(operation_request) => {
                let depends_on = operation_request
                    .depends_on
                    .iter()
                    .map(|name| {
                        step_names.get(name).copied().ok_or_else(|| {
                            evaluation_invalid_input(
                                format!("unknown step dependency '{name}'"),
                                operation.origin.clone(),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let handle = api
                    .step(crate::StepRequest {
                        name: operation_request.name.clone(),
                        description: operation_request.description.clone(),
                        depends_on,
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                step_names.insert(operation_request.name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::AddRun(operation_request) => {
                let artifact = declared.find(
                    &operation_request.artifact,
                    "unknown run artifact",
                    "",
                    &operation.origin,
                )?;
                let depends_on = operation_request
                    .depends_on
                    .iter()
                    .map(|name| {
                        step_names.get(name).copied().ok_or_else(|| {
                            evaluation_invalid_input(
                                format!("unknown step dependency '{name}'"),
                                operation.origin.clone(),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let handle = api
                    .add_run(crate::RunRequest {
                        name: operation_request.name.clone(),
                        artifact,
                        depends_on,
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                step_names.insert(operation_request.name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::InstallArtifact(operation_request) => {
                let artifact = declared.find(
                    &operation_request.artifact,
                    "unknown install artifact",
                    "",
                    &operation.origin,
                )?;
                let depends_on = operation_request
                    .depends_on
                    .iter()
                    .map(|name| {
                        step_names.get(name).copied().ok_or_else(|| {
                            evaluation_invalid_input(
                                format!("unknown step dependency '{name}'"),
                                operation.origin.clone(),
                            )
                        })
                    })
                    .collect::<Result<Vec<_>, _>>()?;
                let handle = api
                    .install(crate::InstallArtifactRequest {
                        name: operation_request.name.clone(),
                        artifact,
                        depends_on,
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                step_names.insert(operation_request.name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::InstallFile(operation_request) => {
                let handle = api
                    .install_file(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                step_names.insert(operation_request.name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::InstallGeneratedFile {
                name,
                generated_name,
            } => {
                let handle = if let Some(generated_id) =
                    generated_names.get(generated_name).copied()
                {
                    api.install_generated_file(name.clone(), generated_id)
                        .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?
                } else if let Some((alias, _kind, query_name)) =
                    parse_dependency_output_identity(generated_name)
                {
                    api.install_file(crate::InstallFileRequest {
                        name: name.clone(),
                        path: format!("$dep/{alias}/{query_name}"),
                        depends_on: Vec::new(),
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?
                } else {
                    return Err(evaluation_invalid_input(
                        format!("unknown generated file '{generated_name}' in graph.install_file"),
                        operation.origin.clone(),
                    ));
                };
                step_names.insert(name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::InstallGeneratedDir {
                name,
                generated_name,
            } => {
                let handle = if let Some(generated_id) =
                    generated_names.get(generated_name).copied()
                {
                    api.install_generated_dir(name.clone(), generated_id)
                        .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?
                } else if let Some((alias, _kind, query_name)) =
                    parse_dependency_output_identity(generated_name)
                {
                    api.install_dir(crate::InstallDirRequest {
                        name: name.clone(),
                        path: format!("$dep/{alias}/{query_name}"),
                        depends_on: Vec::new(),
                    })
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?
                } else {
                    return Err(evaluation_invalid_input(
                        format!("unknown generated dir '{generated_name}' in graph.install_dir"),
                        operation.origin.clone(),
                    ));
                };
                step_names.insert(name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::InstallDir(operation_request) => {
                let handle = api
                    .install_dir(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                step_names.insert(operation_request.name.clone(), handle.step_id);
            }
            BuildEvaluationOperationKind::WriteFile(operation_request) => {
                let handle = api
                    .write_file(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                let generated_file_id = handle.generated_file_id().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!(
                            "output '{}' from graph.write_file must resolve to a local generated file",
                            operation_request.name
                        ),
                        operation.origin.clone(),
                    )
                })?;
                generated_names.insert(operation_request.name.clone(), generated_file_id);
            }
            BuildEvaluationOperationKind::CopyFile(operation_request) => {
                let handle = api
                    .copy_file(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                let generated_file_id = handle.generated_file_id().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!(
                            "output '{}' from graph.copy_file must resolve to a local generated file",
                            operation_request.name
                        ),
                        operation.origin.clone(),
                    )
                })?;
                generated_names.insert(operation_request.name.clone(), generated_file_id);
            }
            BuildEvaluationOperationKind::SystemTool(operation_request) => {
                let handles = api
                    .add_system_tool(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                for (output, handle) in operation_request.outputs.iter().zip(handles) {
                    generated_names.insert(output.clone(), handle.generated_file_id);
                }
            }
            BuildEvaluationOperationKind::SystemToolDir(operation_request) => {
                let output = operation_request.outputs.first().ok_or_else(|| {
                    evaluation_invalid_input(
                        "graph.add_system_tool_dir requires one output directory".to_string(),
                        operation.origin.clone(),
                    )
                })?;
                let handle = api
                    .add_system_tool_dir(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                generated_names.insert(output.clone(), handle.generated_file_id);
            }
            BuildEvaluationOperationKind::Codegen(operation_request) => {
                let handle = api
                    .add_codegen(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                generated_names.insert(operation_request.output.clone(), handle.generated_file_id);
            }
            BuildEvaluationOperationKind::CodegenDir(operation_request) => {
                let handle = api
                    .add_codegen_dir(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                generated_names.insert(operation_request.output.clone(), handle.generated_file_id);
            }
            BuildEvaluationOperationKind::Dependency(operation_request) => {
                dependency_requests.push(operation_request.clone());
                api.dependency(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
            }
            BuildEvaluationOperationKind::DependencyOverride(_) => {}
            BuildEvaluationOperationKind::AddModule(operation_request) => {
                let handle = api
                    .add_module(operation_request.clone())
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
                module_names.insert(handle.name.clone(), handle.module_id);
            }
            BuildEvaluationOperationKind::ArtifactLink { artifact, linked } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.link",
                        &operation.origin,
                    )?
                    .artifact_id;
                let linked_id = declared
                    .find(
                        linked,
                        "unknown artifact",
                        " in artifact.link",
                        &operation.origin,
                    )?
                    .artifact_id;
                api.artifact_link(artifact_id, linked_id);
            }
            BuildEvaluationOperationKind::ArtifactLinkSystemLibrary { artifact, request } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.link",
                        &operation.origin,
                    )?
                    .artifact_id;
                api.artifact_link_system_library(artifact_id, request.clone());
            }
            BuildEvaluationOperationKind::ArtifactImport {
                artifact,
                module_name,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.import",
                        &operation.origin,
                    )?
                    .artifact_id;
                let module_id = if let Some(module_id) = module_names.get(module_name).copied() {
                    module_id
                } else if let Some((alias, query_name)) =
                    parse_dependency_module_identity(module_name)
                {
                    let synthetic_name = format!("dep:{alias}:{query_name}");
                    let module_id = api
                        .graph_mut()
                        .add_module(crate::graph::BuildModuleKind::Imported, synthetic_name);
                    module_names.insert(module_name.clone(), module_id);
                    module_id
                } else {
                    return Err(evaluation_invalid_input(
                        format!("unknown module '{module_name}' in artifact.import"),
                        operation.origin.clone(),
                    ));
                };
                api.artifact_import(artifact_id, module_id);
            }
            BuildEvaluationOperationKind::ArtifactAddAsm {
                artifact,
                relative_path,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.add_asm",
                        &operation.origin,
                    )?
                    .artifact_id;
                api.artifact_add_asm(artifact_id, relative_path.clone());
            }
            BuildEvaluationOperationKind::ArtifactAddGenerated {
                artifact,
                generated_name,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.add_generated",
                        &operation.origin,
                    )?
                    .artifact_id;
                let gen_id = generated_names.get(generated_name).copied().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!("unknown generated file '{generated_name}' in artifact.add_generated"),
                        operation.origin.clone(),
                    )
                })?;
                api.artifact_add_generated(artifact_id, gen_id);
            }
            BuildEvaluationOperationKind::ArtifactAddCImport {
                artifact,
                request: c_import,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.add_c_import",
                        &operation.origin,
                    )?
                    .artifact_id;
                let mut c_import = c_import.clone();
                c_import.target = c_import
                    .target
                    .as_deref()
                    .map(|declared| {
                        resolve_c_import_target(
                            declared,
                            request,
                            &option_declarations,
                            &resolved_options,
                            operation.origin.clone(),
                        )
                    })
                    .transpose()?;
                api.add_c_import(artifact_id, c_import)
                    .map_err(|error| evaluation_api_error(error, operation.origin.clone()))?;
            }
            BuildEvaluationOperationKind::ArtifactSetAbiVersion {
                artifact,
                major,
                minor,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.set_abi_version",
                        &operation.origin,
                    )?
                    .artifact_id;
                api.graph_mut()
                    .set_artifact_abi_version(artifact_id, *major, *minor);
            }
            BuildEvaluationOperationKind::ArtifactAddAbiExport {
                artifact,
                routine,
                symbol,
                handle: handle_domain,
                handle_role,
                destroy,
            } => {
                let artifact_id = declared
                    .find(
                        artifact,
                        "unknown artifact",
                        " in artifact.add_abi_export",
                        &operation.origin,
                    )?
                    .artifact_id;
                api.graph_mut().add_artifact_abi_export(
                    artifact_id,
                    crate::graph::BuildAbiExport {
                        routine: routine.clone(),
                        symbol: symbol.clone(),
                        handle: handle_domain.clone(),
                        handle_role: handle_role.clone(),
                        destroy: destroy.clone(),
                    },
                );
            }
            BuildEvaluationOperationKind::RunAddArg {
                run_name,
                kind,
                value,
            } => {
                let step_id = step_names.get(run_name).copied().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!("unknown run step '{run_name}' in run.add_arg"),
                        operation.origin.clone(),
                    )
                })?;
                let arg = match kind {
                    BuildEvaluationRunArgKind::Literal => {
                        crate::graph::BuildRunArg::Literal(value.clone())
                    }
                    BuildEvaluationRunArgKind::GeneratedFile => {
                        if let Some(gen_id) = generated_names.get(value).copied() {
                            crate::graph::BuildRunArg::GeneratedFile(gen_id)
                        } else if let Some((alias, _kind, query_name)) =
                            parse_dependency_output_identity(value)
                        {
                            crate::graph::BuildRunArg::Path(format!("$dep/{alias}/{query_name}"))
                        } else {
                            return Err(evaluation_invalid_input(
                                format!("unknown generated file '{value}' in run.add_file_arg"),
                                operation.origin.clone(),
                            ));
                        }
                    }
                    BuildEvaluationRunArgKind::Path => {
                        crate::graph::BuildRunArg::Path(value.clone())
                    }
                };
                api.run_add_arg(step_id, arg);
            }
            BuildEvaluationOperationKind::RunCapture {
                run_name,
                output_name,
            } => {
                let step_id = step_names.get(run_name).copied().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!("unknown run step '{run_name}' in run.capture_stdout"),
                        operation.origin.clone(),
                    )
                })?;
                let handle = api.run_capture_stdout(step_id, output_name.clone());
                let generated_file_id = handle.generated_file_id().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!(
                            "output '{}' from run.capture_stdout must resolve to a local generated file",
                            output_name
                        ),
                        operation.origin.clone(),
                    )
                })?;
                generated_names.insert(output_name.clone(), generated_file_id);
            }
            BuildEvaluationOperationKind::RunSetEnv {
                run_name,
                key,
                value,
            } => {
                let step_id = step_names.get(run_name).copied().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!("unknown run step '{run_name}' in run.set_env"),
                        operation.origin.clone(),
                    )
                })?;
                api.run_set_env(step_id, key.clone(), value.clone());
            }
            BuildEvaluationOperationKind::StepAttach {
                step_name,
                generated_name,
            } => {
                let step_id = step_names.get(step_name).copied().ok_or_else(|| {
                    evaluation_invalid_input(
                        format!("unknown step '{step_name}' in step.attach"),
                        operation.origin.clone(),
                    )
                })?;
                let gen_id = generated_names
                    .get(generated_name)
                    .copied()
                    .ok_or_else(|| {
                        evaluation_invalid_input(
                            format!("unknown generated file '{generated_name}' in step.attach"),
                            operation.origin.clone(),
                        )
                    })?;
                api.step_attach(step_id, gen_id);
            }
            BuildEvaluationOperationKind::Unsupported { label } => {
                return Err(evaluation_error(
                    BuildEvaluationErrorKind::Unsupported,
                    format!("unsupported build operation: {label}"),
                    operation.origin.clone(),
                ));
            }
        }
    }

    if let Some(validation_error) = graph.validate().into_iter().next() {
        return Err(evaluation_error(
            BuildEvaluationErrorKind::ValidationFailed,
            validation_error.message,
            None,
        ));
    }

    Ok(BuildEvaluationResult::new(
        BuildEvaluationBoundary::GraphConstructionSubset,
        canonical_graph_construction_capabilities(),
        request.package_root.clone(),
        option_declarations,
        resolved_options,
        dependency_requests,
        graph,
    ))
}

/// Which level of section 4.4's target precedence supplied an artifact's
/// target.
///
/// The order is fixed and total: an explicit command-line override wins, then
/// the artifact's own target from evaluated `build.fol`, then the resolved
/// host. The variants are ordered so that a lower discriminant outranks a
/// higher one, which is what `wins_over` reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum TargetSource {
    CommandLine,
    Artifact,
    Host,
}

impl TargetSource {
    pub const ORDER: &'static [Self] = &[Self::CommandLine, Self::Artifact, Self::Host];

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CommandLine => "command-line override",
            Self::Artifact => "artifact target",
            Self::Host => "resolved host",
        }
    }

    /// Whether this source takes precedence over `other`.
    pub fn wins_over(self, other: Self) -> bool {
        self < other
    }
}

#[cfg(test)]
mod target_precedence_tests {
    use super::TargetSource;

    #[test]
    fn precedence_is_command_line_then_artifact_then_host() {
        assert_eq!(
            TargetSource::ORDER,
            &[
                TargetSource::CommandLine,
                TargetSource::Artifact,
                TargetSource::Host
            ]
        );
        assert!(TargetSource::CommandLine.wins_over(TargetSource::Artifact));
        assert!(TargetSource::CommandLine.wins_over(TargetSource::Host));
        assert!(TargetSource::Artifact.wins_over(TargetSource::Host));
    }

    #[test]
    fn precedence_is_a_strict_total_order() {
        for (index, higher) in TargetSource::ORDER.iter().enumerate() {
            assert!(
                !higher.wins_over(*higher),
                "{higher:?} must not outrank itself"
            );
            for lower in &TargetSource::ORDER[index + 1..] {
                assert!(higher.wins_over(*lower));
                assert!(
                    !lower.wins_over(*higher),
                    "precedence must not be symmetric between {higher:?} and {lower:?}"
                );
            }
        }
    }
}
