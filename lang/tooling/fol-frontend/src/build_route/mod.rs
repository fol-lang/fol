use crate::{FrontendError, FrontendErrorKind, FrontendProfile, FrontendResult, FrontendWorkspace};
use std::path::PathBuf;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendBuildWorkflowMode {
    Modern,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrontendBuildStep {
    Build,
    Run,
    Test,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendMemberBuildRoute {
    pub member_root: PathBuf,
    pub package_name: String,
    pub mode: FrontendBuildWorkflowMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendWorkspaceBuildRoute {
    pub requested_step: String,
    pub members: Vec<FrontendMemberBuildRoute>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendWorkspaceBuildRequest {
    pub requested_step: String,
    pub profile: FrontendProfile,
    pub run_args: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FrontendMemberExecutionPlan {
    steps: Vec<FrontendMemberPlannedStep>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FrontendMemberPlannedStep {
    name: String,
    description: Option<String>,
    default_kind: Option<fol_package::BuildDefaultStepKind>,
    execution: Option<FrontendStepExecutionKind>,
    selection: Option<crate::compile::FrontendArtifactExecutionSelection>,
    ambiguous_selection: bool,
    /// For the default `build` step over several executables: build them
    /// all instead of demanding a named step.
    fan_out_selections: Vec<crate::compile::FrontendArtifactExecutionSelection>,
    available_models: Vec<fol_backend::BackendFolModel>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FrontendStepExecutionKind {
    Build,
    Run,
    Test,
    Check,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedWorkspaceStepExecution {
    execution: FrontendStepExecutionKind,
    selections: Vec<crate::compile::FrontendArtifactExecutionSelection>,
}

impl FrontendBuildWorkflowMode {
    pub fn from_package_build_mode(mode: fol_package::PackageBuildMode) -> Option<Self> {
        match mode {
            fol_package::PackageBuildMode::ModernOnly => Some(FrontendBuildWorkflowMode::Modern),
            _ => None,
        }
    }
}

impl FrontendBuildStep {
    pub fn as_str(self) -> &'static str {
        match self {
            FrontendBuildStep::Build => "build",
            FrontendBuildStep::Run => "run",
            FrontendBuildStep::Test => "test",
            FrontendBuildStep::Check => "check",
        }
    }

    pub fn default_for_code_subcommand(command: &crate::CodeSubcommand) -> Self {
        match command {
            crate::CodeSubcommand::Build(_) => FrontendBuildStep::Build,
            crate::CodeSubcommand::Run(_) => FrontendBuildStep::Run,
            crate::CodeSubcommand::Test(_) => FrontendBuildStep::Test,
            crate::CodeSubcommand::Check(_) => FrontendBuildStep::Check,
            crate::CodeSubcommand::Emit(_) => FrontendBuildStep::Build,
            // `code explain` is dispatched directly and never enters workspace
            // build-step routing, so it has no build step of its own.
            crate::CodeSubcommand::Explain(_) => unreachable!(
                "code explain is dispatched directly and never routes through build steps"
            ),
        }
    }
}

pub fn requested_workspace_step(
    command: &crate::CodeSubcommand,
    override_step: Option<&str>,
) -> String {
    override_step.map(str::to_string).unwrap_or_else(|| {
        FrontendBuildStep::default_for_code_subcommand(command)
            .as_str()
            .to_string()
    })
}

pub fn plan_workspace_build_route(
    workspace: &FrontendWorkspace,
    requested_step: impl Into<String>,
) -> FrontendResult<FrontendWorkspaceBuildRoute> {
    let members = workspace
        .members
        .iter()
        .map(|member| {
            let build_path = member.root.join("build.fol");
            let metadata = fol_package::parse_package_metadata_from_build(&build_path)?;
            let mode = load_member_build_mode(&build_path)?;
            Ok(FrontendMemberBuildRoute {
                member_root: member.root.clone(),
                package_name: metadata.name,
                mode,
            })
        })
        .collect::<FrontendResult<Vec<_>>>()?;

    Ok(FrontendWorkspaceBuildRoute {
        requested_step: requested_step.into(),
        members,
    })
}

fn load_member_build_mode(
    build_path: &std::path::Path,
) -> FrontendResult<FrontendBuildWorkflowMode> {
    let mode = fol_package::parse_package_build_mode(build_path)?;
    FrontendBuildWorkflowMode::from_package_build_mode(mode).ok_or_else(|| {
        FrontendError::new(
            FrontendErrorKind::Internal,
            format!(
                "workspace member build '{}' has an unmappable build mode",
                build_path.display()
            ),
        )
    })
}

pub(crate) fn resolve_workspace_build_selections(
    workspace: &FrontendWorkspace,
    config: &crate::FrontendConfig,
    profile: FrontendProfile,
) -> FrontendResult<Vec<crate::compile::FrontendArtifactExecutionSelection>> {
    let effective_config = execution_config_for_profile(config, profile);
    let requested_step = config
        .build_step_override
        .as_deref()
        .unwrap_or(FrontendBuildStep::Build.as_str());
    let Ok(route) = plan_workspace_build_route(workspace, requested_step) else {
        return Ok(Vec::new());
    };
    let member_plans = route
        .members
        .iter()
        .map(|member| plan_member_execution(workspace, member, &effective_config))
        .collect::<FrontendResult<Vec<_>>>()?;
    if !member_plans
        .iter()
        .any(|plan| plan.steps.iter().any(|step| step.name == requested_step))
    {
        return Ok(Vec::new());
    }
    let resolved = resolve_requested_step_execution(requested_step, &member_plans)?;
    Ok(resolved.selections)
}

pub fn execute_workspace_build_route(
    workspace: &FrontendWorkspace,
    config: &crate::FrontendConfig,
    request: &FrontendWorkspaceBuildRequest,
) -> FrontendResult<crate::FrontendCommandResult> {
    let effective_config = execution_config_for_profile(config, request.profile);
    crate::fetch::sync_local_dependencies_with_config(workspace, &effective_config)?;
    let route = plan_workspace_build_route(workspace, request.requested_step.clone())?;
    let member_plans = route
        .members
        .iter()
        .map(|member| plan_member_execution(workspace, member, &effective_config))
        .collect::<FrontendResult<Vec<_>>>()?;
    let requested_step = request.requested_step.as_str();
    if !member_plans
        .iter()
        .any(|plan| plan.steps.iter().any(|step| step.name == requested_step))
    {
        return Err(unknown_workspace_build_step_error(
            requested_step,
            &route,
            &member_plans,
        ));
    }

    let resolved = resolve_requested_step_execution(requested_step, &member_plans)?;

    match resolved.execution {
        FrontendStepExecutionKind::Build => {
            if resolved.selections.is_empty() {
                crate::build_workspace_for_profile_with_config(
                    workspace,
                    &effective_config,
                    request.profile,
                )
            } else {
                crate::compile::build_selected_artifacts_for_profile_with_config(
                    workspace,
                    &effective_config,
                    request.profile,
                    &resolved.selections,
                    requested_step == FrontendBuildStep::Build.as_str()
                        || requested_step == "install",
                )
            }
        }
        FrontendStepExecutionKind::Check => {
            crate::check_workspace_with_config(workspace, &effective_config)
        }
        FrontendStepExecutionKind::Run => match resolved.selections.as_slice() {
            [] => crate::run_workspace_with_args_and_config(
                workspace,
                &effective_config,
                &request.run_args,
            ),
            [selection] => crate::compile::run_selected_artifact_with_args_and_config(
                workspace,
                &effective_config,
                request.profile,
                selection,
                &request.run_args,
            ),
            selections => Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "workspace build execution step '{}' resolved to {} runnable artifacts",
                    requested_step,
                    selections.len()
                ),
            )),
        },
        FrontendStepExecutionKind::Test => {
            if resolved.selections.is_empty() {
                crate::test_workspace_with_config(workspace, &effective_config)
            } else {
                crate::compile::test_selected_artifacts_with_config(
                    workspace,
                    &effective_config,
                    request.profile,
                    &resolved.selections,
                )
            }
        }
    }
}

fn execution_config_for_profile(
    config: &crate::FrontendConfig,
    profile: FrontendProfile,
) -> crate::FrontendConfig {
    let mut effective = config.clone();
    // The frontend profile supplies the standard optimization default. An
    // explicit --optimize/-Doptimize value remains authoritative.
    if effective.build_optimize_override.is_none() {
        effective.build_optimize_override = Some(
            match profile {
                FrontendProfile::Debug => fol_package::BuildOptimizeMode::Debug,
                FrontendProfile::Release => fol_package::BuildOptimizeMode::ReleaseSafe,
            }
            .as_str()
            .to_owned(),
        );
    }
    effective
}

pub(crate) fn plan_member_execution(
    workspace: &FrontendWorkspace,
    member: &FrontendMemberBuildRoute,
    config: &crate::FrontendConfig,
) -> FrontendResult<FrontendMemberExecutionPlan> {
    plan_member_execution_from_build_source(workspace, member, config)
}

fn plan_member_execution_from_build_source(
    workspace: &FrontendWorkspace,
    member: &FrontendMemberBuildRoute,
    config: &crate::FrontendConfig,
) -> FrontendResult<FrontendMemberExecutionPlan> {
    let evaluated = crate::compile::evaluate_package_build(&member.member_root, config)?;
    let Some(mut evaluated) = evaluated else {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "package '{}' declares nothing to build in '{}'",
                member.package_name,
                member.member_root.join("build.fol").display()
            ),
        )
        .with_note(
            "declare an artifact, e.g. `graph.add_exe({ name = \"app\", root = \"src/main.fol\" })`",
        ));
    };
    crate::compile::validate_build_dependency_queries_with_eval(
        workspace,
        config,
        &member.member_root,
        &evaluated,
    )?;
    crate::compile::resolve_artifact_dependency_c_imports(
        workspace,
        config,
        &member.member_root,
        &mut evaluated,
    )?;

    plan_member_execution_from_graph(member, &evaluated.result.graph, &evaluated.evaluated, true)
}

pub(crate) fn plan_member_execution_from_graph(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    synthesize_defaults: bool,
) -> FrontendResult<FrontendMemberExecutionPlan> {
    let mut steps = fol_package::project_graph_steps(graph)
        .into_iter()
        .map(|step| {
            if step.name == "build"
                && step.default_kind == Some(fol_package::BuildDefaultStepKind::Build)
            {
                if let Some(build) = default_build_step(member, graph, evaluated) {
                    return FrontendMemberPlannedStep {
                        description: step.description.or(build.description),
                        ..build
                    };
                }
            }
            let selection =
                selection_for_step(member, graph, evaluated, &step.name, step.default_kind);
            // A step whose artifact binding already resolved (explicit
            // graph binding or exact artifact name) is never ambiguous;
            // the multi-artifact heuristic only applies to unresolved
            // default selections.
            let ambiguous_selection = selection.is_none()
                && step_has_ambiguous_default_selection(graph, evaluated, step.default_kind);
            // The default `build` or `install` step over several targets fans out
            // over all of them; only `run`/`test` require a single target.
            let fan_out_selections = if ambiguous_selection
                && matches!(
                    step.default_kind,
                    Some(fol_package::BuildDefaultStepKind::Build)
                        | Some(fol_package::BuildDefaultStepKind::Install)
                ) {
                match step.default_kind {
                    Some(fol_package::BuildDefaultStepKind::Install) => {
                        install_selections(member, graph, evaluated)
                    }
                    _ => all_selections(
                        member,
                        graph,
                        evaluated,
                        fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
                    ),
                }
            } else {
                Vec::new()
            };
            FrontendMemberPlannedStep {
                selection,
                ambiguous_selection,
                fan_out_selections,
                available_models: models_for_step(graph, evaluated, &step.name, step.default_kind),
                description: step.description,
                default_kind: step.default_kind,
                name: step.name,
                execution: step.default_kind.and_then(step_execution_kind_from_default),
            }
        })
        .collect::<Vec<_>>();
    if synthesize_defaults {
        for step in synthesized_default_steps(member, graph, evaluated) {
            if !steps.iter().any(|existing| existing.name == step.name) {
                steps.push(step);
            }
        }
    }
    if !steps.iter().any(|step| step.name == "check") {
        steps.push(FrontendMemberPlannedStep {
            fan_out_selections: Vec::new(),
            name: "check".to_string(),
            description: Some("Typecheck the workspace graph".to_string()),
            default_kind: Some(fol_package::BuildDefaultStepKind::Check),
            execution: Some(FrontendStepExecutionKind::Check),
            selection: None,
            ambiguous_selection: false,
            available_models: Vec::new(),
        });
    }
    if steps.is_empty() {
        return Err(FrontendError::new(
            FrontendErrorKind::Internal,
            format!(
                "workspace member '{}' produced an empty graph-driven step plan",
                member.package_name
            ),
        ));
    }
    steps.sort_by(|left, right| left.name.cmp(&right.name));
    steps.dedup_by(|left, right| {
        left.name == right.name
            && left.execution == right.execution
            && left.selection == right.selection
    });
    Ok(FrontendMemberExecutionPlan { steps })
}

fn selection_for_step(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    step_name: &str,
    default_kind: Option<fol_package::BuildDefaultStepKind>,
) -> Option<crate::compile::FrontendArtifactExecutionSelection> {
    if let Some(binding) = evaluated
        .step_bindings
        .iter()
        .find(|binding| binding.step_name == step_name)
    {
        if let Some(artifact) = &binding.artifact {
            return evaluated
                .artifact(artifact)
                .map(|artifact| artifact_selection(member, graph, evaluated, artifact));
        }
    }
    if let Some(artifact) = evaluated
        .artifacts
        .iter()
        .find(|artifact| artifact.name == step_name)
    {
        return Some(artifact_selection(member, graph, evaluated, artifact));
    }
    match default_kind {
        Some(fol_package::BuildDefaultStepKind::Build)
        | Some(fol_package::BuildDefaultStepKind::Run) => single_selection(
            member,
            graph,
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
        ),
        Some(fol_package::BuildDefaultStepKind::Test) => single_selection(
            member,
            graph,
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
        ),
        Some(fol_package::BuildDefaultStepKind::Install) => {
            let installed = install_selections(member, graph, evaluated);
            (installed.len() == 1).then(|| installed.into_iter().next().unwrap())
        }
        _ => None,
    }
}

fn synthesized_default_steps(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
) -> Vec<FrontendMemberPlannedStep> {
    let mut steps = Vec::new();
    steps.extend(default_build_step(member, graph, evaluated));

    let executable_count = artifact_count(
        evaluated,
        fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
    );
    if executable_count > 0 {
        let selection = single_selection(
            member,
            graph,
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
        );
        steps.push(FrontendMemberPlannedStep {
            fan_out_selections: Vec::new(),
            name: "run".to_string(),
            description: Some("Run the default executable artifact".to_string()),
            default_kind: Some(fol_package::BuildDefaultStepKind::Run),
            execution: Some(FrontendStepExecutionKind::Run),
            selection,
            ambiguous_selection: executable_count > 1,
            available_models: artifact_models(
                evaluated,
                fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
            ),
        });
    }
    let test_count = artifact_count(
        evaluated,
        fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
    );
    if test_count > 0 {
        let selection = single_selection(
            member,
            graph,
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
        );
        steps.push(FrontendMemberPlannedStep {
            fan_out_selections: Vec::new(),
            name: "test".to_string(),
            description: Some("Run the default test artifact".to_string()),
            default_kind: Some(fol_package::BuildDefaultStepKind::Test),
            execution: Some(FrontendStepExecutionKind::Test),
            selection,
            ambiguous_selection: test_count > 1,
            available_models: artifact_models(
                evaluated,
                fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
            ),
        });
    }

    steps
}

/// The artifacts that `fol code build` makes, in declaration order: every
/// executable, and every library that is marked for installation. A package
/// without an executable also builds its only static library, or its only
/// shared library if it has no static one.
fn default_build_artifacts<'a>(
    graph: &fol_package::BuildGraph,
    evaluated: &'a fol_package::build_eval::EvaluatedBuildProgram,
) -> Vec<&'a fol_package::build_runtime::BuildRuntimeArtifact> {
    use fol_package::build_runtime::BuildRuntimeArtifactKind as Kind;

    let installed = |artifact: &fol_package::build_runtime::BuildRuntimeArtifact| {
        graph.installs().iter().any(|install| {
            install.target
                == Some(fol_package::BuildInstallTarget::Artifact(
                    artifact.artifact_id,
                ))
        })
    };
    let only_library = library_kind_without_executable(evaluated)
        .filter(|kind| artifact_count(evaluated, *kind) == 1);
    evaluated
        .artifacts
        .iter()
        .filter(|artifact| match artifact.kind {
            Kind::Executable => true,
            Kind::StaticLibrary | Kind::SharedLibrary => {
                only_library == Some(artifact.kind) || installed(artifact)
            }
            Kind::Test | Kind::Object => false,
        })
        .collect()
}

/// What a package without an executable builds. A static library for Windows is
/// refused, so a shared one goes before it there.
fn library_kind_without_executable(
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
) -> Option<fol_package::build_runtime::BuildRuntimeArtifactKind> {
    use fol_package::build_runtime::BuildRuntimeArtifactKind as Kind;

    if artifact_count(evaluated, Kind::Executable) > 0 {
        return None;
    }
    let for_windows = |artifact: &fol_package::build_runtime::BuildRuntimeArtifact| {
        artifact.target.os() == fol_types::TargetOs::Windows
    };
    let kinds = match evaluated.artifacts.iter().any(for_windows) {
        true => [Kind::SharedLibrary, Kind::StaticLibrary],
        false => [Kind::StaticLibrary, Kind::SharedLibrary],
    };
    kinds
        .into_iter()
        .find(|kind| artifact_count(evaluated, *kind) > 0)
}

/// The `build` step over `default_build_artifacts`. It is ambiguous when a
/// package has only libraries, several of one kind, and installs none.
fn default_build_step(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
) -> Option<FrontendMemberPlannedStep> {
    let artifacts = default_build_artifacts(graph, evaluated);
    let library_kind = library_kind_without_executable(evaluated);
    if artifacts.is_empty() && library_kind.is_none() {
        return None;
    }
    let mut selections = artifacts
        .iter()
        .map(|artifact| artifact_selection(member, graph, evaluated, artifact))
        .collect::<Vec<_>>();
    let (selection, fan_out_selections) = match selections.len() {
        1 => (selections.pop(), Vec::new()),
        _ => (None, selections),
    };
    Some(FrontendMemberPlannedStep {
        name: "build".to_string(),
        description: Some(
            match library_kind {
                Some(_) => "Build default library artifacts",
                None => "Build default executable artifacts",
            }
            .to_string(),
        ),
        default_kind: Some(fol_package::BuildDefaultStepKind::Build),
        execution: Some(FrontendStepExecutionKind::Build),
        ambiguous_selection: selection.is_none(),
        selection,
        fan_out_selections,
        available_models: match library_kind {
            Some(kind) if artifacts.is_empty() => artifact_models(evaluated, kind),
            _ => distinct_models(artifacts),
        },
    })
}

fn step_has_ambiguous_default_selection(
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    default_kind: Option<fol_package::BuildDefaultStepKind>,
) -> bool {
    match default_kind {
        Some(fol_package::BuildDefaultStepKind::Build)
        | Some(fol_package::BuildDefaultStepKind::Run) => {
            artifact_count(
                evaluated,
                fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
            ) > 1
        }
        Some(fol_package::BuildDefaultStepKind::Test) => {
            artifact_count(
                evaluated,
                fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
            ) > 1
        }
        Some(fol_package::BuildDefaultStepKind::Install) => {
            install_target_artifacts(graph, evaluated).len() > 1
        }
        _ => false,
    }
}

fn artifact_count(
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    kind: fol_package::build_runtime::BuildRuntimeArtifactKind,
) -> usize {
    evaluated
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == kind)
        .count()
}

fn artifact_models(
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    kind: fol_package::build_runtime::BuildRuntimeArtifactKind,
) -> Vec<fol_backend::BackendFolModel> {
    distinct_models(
        evaluated
            .artifacts
            .iter()
            .filter(|artifact| artifact.kind == kind),
    )
}

fn distinct_models<'a>(
    artifacts: impl IntoIterator<Item = &'a fol_package::build_runtime::BuildRuntimeArtifact>,
) -> Vec<fol_backend::BackendFolModel> {
    let mut models = artifacts
        .into_iter()
        .map(|artifact| backend_fol_model(artifact.fol_model))
        .collect::<Vec<_>>();
    models.sort_by_key(|model| match model {
        fol_backend::BackendFolModel::Core => 0,
        fol_backend::BackendFolModel::Memo => 1,
        fol_backend::BackendFolModel::Std => 1,
    });
    models.dedup();
    models
}

fn models_for_step(
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    step_name: &str,
    default_kind: Option<fol_package::BuildDefaultStepKind>,
) -> Vec<fol_backend::BackendFolModel> {
    if let Some(binding) = evaluated
        .step_bindings
        .iter()
        .find(|binding| binding.step_name == step_name)
    {
        if let Some(artifact) = &binding.artifact {
            return evaluated
                .artifact(artifact)
                .map(|artifact| vec![backend_fol_model(artifact.fol_model)])
                .unwrap_or_default();
        }
    }
    if let Some(artifact) = evaluated
        .artifacts
        .iter()
        .find(|artifact| artifact.name == step_name)
    {
        return vec![backend_fol_model(artifact.fol_model)];
    }
    match default_kind {
        Some(fol_package::BuildDefaultStepKind::Build)
        | Some(fol_package::BuildDefaultStepKind::Run) => artifact_models(
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Executable,
        ),
        Some(fol_package::BuildDefaultStepKind::Test) => artifact_models(
            evaluated,
            fol_package::build_runtime::BuildRuntimeArtifactKind::Test,
        ),
        Some(fol_package::BuildDefaultStepKind::Install) => {
            let mut models = install_target_artifacts(graph, evaluated)
                .into_iter()
                .map(|artifact| backend_fol_model(artifact.fol_model))
                .collect::<Vec<_>>();
            models.sort_by_key(|model| match model {
                fol_backend::BackendFolModel::Core => 0,
                fol_backend::BackendFolModel::Memo => 1,
                fol_backend::BackendFolModel::Std => 1,
            });
            models.dedup();
            models
        }
        _ => Vec::new(),
    }
}

fn install_target_artifacts<'a>(
    graph: &fol_package::BuildGraph,
    evaluated: &'a fol_package::build_eval::EvaluatedBuildProgram,
) -> Vec<&'a fol_package::build_runtime::BuildRuntimeArtifact> {
    let mut seen = std::collections::BTreeSet::new();
    let mut artifacts = Vec::new();
    for install in graph.installs() {
        if let Some(fol_package::BuildInstallTarget::Artifact(artifact_id)) = &install.target {
            if seen.insert(*artifact_id) {
                if let Some(artifact) = evaluated
                    .artifacts
                    .iter()
                    .find(|candidate| candidate.artifact_id == *artifact_id)
                {
                    artifacts.push(artifact);
                }
            }
        }
    }
    if !artifacts.is_empty() {
        return artifacts;
    }
    let executables = evaluated
        .artifacts
        .iter()
        .filter(|artifact| {
            artifact.kind == fol_package::build_runtime::BuildRuntimeArtifactKind::Executable
        })
        .collect::<Vec<_>>();
    if !executables.is_empty() {
        return executables;
    }
    evaluated
        .artifacts
        .iter()
        .filter(|artifact| {
            matches!(
                artifact.kind,
                fol_package::build_runtime::BuildRuntimeArtifactKind::StaticLibrary
                    | fol_package::build_runtime::BuildRuntimeArtifactKind::SharedLibrary
            )
        })
        .collect()
}

fn install_selections(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
) -> Vec<crate::compile::FrontendArtifactExecutionSelection> {
    install_target_artifacts(graph, evaluated)
        .into_iter()
        .map(|artifact| artifact_selection(member, graph, evaluated, artifact))
        .collect()
}

/// Every artifact of the given kind as an execution selection, in
/// declaration order. The default `build` step uses this to fan out over
/// all executables.
fn all_selections(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    kind: fol_package::build_runtime::BuildRuntimeArtifactKind,
) -> Vec<crate::compile::FrontendArtifactExecutionSelection> {
    evaluated
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == kind)
        .map(|artifact| artifact_selection(member, graph, evaluated, artifact))
        .collect()
}

fn single_selection(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    kind: fol_package::build_runtime::BuildRuntimeArtifactKind,
) -> Option<crate::compile::FrontendArtifactExecutionSelection> {
    let artifacts = evaluated
        .artifacts
        .iter()
        .filter(|artifact| artifact.kind == kind)
        .collect::<Vec<_>>();
    (artifacts.len() == 1).then(|| artifact_selection(member, graph, evaluated, artifacts[0]))
}

fn artifact_selection(
    member: &FrontendMemberBuildRoute,
    graph: &fol_package::BuildGraph,
    evaluated: &fol_package::build_eval::EvaluatedBuildProgram,
    artifact: &fol_package::build_runtime::BuildRuntimeArtifact,
) -> crate::compile::FrontendArtifactExecutionSelection {
    let has_bundled_std = crate::compile::evaluated_program_declares_bundled_std(evaluated);
    let capability_model = match backend_fol_model(artifact.fol_model) {
        fol_backend::BackendFolModel::Std => fol_backend::BackendFolModel::Memo,
        other => other,
    };
    let linked = linked_artifacts(graph, artifact.artifact_id)
        .into_iter()
        .filter_map(|id| {
            evaluated
                .artifacts
                .iter()
                .find(|candidate| candidate.artifact_id == id)
        })
        .map(|provider| artifact_selection(member, graph, evaluated, provider))
        .collect();
    crate::compile::FrontendArtifactExecutionSelection {
        package_root: member.member_root.clone(),
        label: artifact.name.clone(),
        root_module: Some(artifact.root_module.clone()),
        artifact_capabilities: evaluated
            .artifacts
            .iter()
            .map(|candidate| crate::compile::DeclaredArtifactCapability {
                root_module: candidate.root_module.clone(),
                board: candidate.board,
                pointer_width: candidate.target.pointer_width(),
                model: match backend_fol_model(candidate.fol_model) {
                    fol_backend::BackendFolModel::Std => fol_backend::BackendFolModel::Memo,
                    other => other,
                },
            })
            .collect(),
        capability_model,
        fol_model: crate::compile::effective_runtime_model_for_package_with_bundled_std(
            &member.member_root,
            capability_model,
            has_bundled_std,
        ),
        has_bundled_std,
        target: artifact.target.clone(),
        optimize: artifact.optimize,
        c_imports: artifact.c_imports.clone(),
        graph_binding: Some(crate::compile::FrontendArtifactGraphBinding {
            graph: graph.clone(),
            artifact_id: artifact.artifact_id,
        }),
        linked,
    }
}

/// Every artifact that `artifact` links, directly or through another, with
/// providers before the artifacts that need them. A cycle yields nothing, and
/// resolving the link plan reports it.
fn linked_artifacts(
    graph: &fol_package::BuildGraph,
    artifact: fol_package::BuildArtifactId,
) -> Vec<fol_package::BuildArtifactId> {
    fn visit(
        graph: &fol_package::BuildGraph,
        artifact: fol_package::BuildArtifactId,
        path: &mut Vec<fol_package::BuildArtifactId>,
        ordered: &mut Vec<fol_package::BuildArtifactId>,
    ) -> bool {
        if path.contains(&artifact) {
            return false;
        }
        path.push(artifact);
        let acyclic = graph
            .artifact_links_for(artifact)
            .all(|provider| ordered.contains(&provider) || visit(graph, provider, path, ordered));
        path.pop();
        ordered.push(artifact);
        acyclic
    }
    let mut ordered = Vec::new();
    if !visit(graph, artifact, &mut Vec::new(), &mut ordered) {
        return Vec::new();
    }
    ordered.pop();
    ordered
}

fn backend_fol_model(
    model: fol_package::build_artifact::BuildArtifactFolModel,
) -> fol_backend::BackendFolModel {
    match model {
        fol_package::build_artifact::BuildArtifactFolModel::Core => {
            fol_backend::BackendFolModel::Core
        }
        fol_package::build_artifact::BuildArtifactFolModel::Memo => {
            fol_backend::BackendFolModel::Memo
        }
    }
}

fn step_execution_kind_from_default(
    kind: fol_package::BuildDefaultStepKind,
) -> Option<FrontendStepExecutionKind> {
    match kind {
        fol_package::BuildDefaultStepKind::Build => Some(FrontendStepExecutionKind::Build),
        fol_package::BuildDefaultStepKind::Run => Some(FrontendStepExecutionKind::Run),
        fol_package::BuildDefaultStepKind::Test => Some(FrontendStepExecutionKind::Test),
        fol_package::BuildDefaultStepKind::Check => Some(FrontendStepExecutionKind::Check),
        fol_package::BuildDefaultStepKind::Install => Some(FrontendStepExecutionKind::Build),
    }
}

fn resolve_requested_step_execution(
    requested_step: &str,
    member_plans: &[FrontendMemberExecutionPlan],
) -> FrontendResult<ResolvedWorkspaceStepExecution> {
    let mut resolved = None;
    let mut selections = Vec::new();
    let mut saw_untargeted = false;
    for step in member_plans
        .iter()
        .flat_map(|plan| plan.steps.iter())
        .filter(|step| step.name == requested_step)
    {
        let Some(execution_kind) = step.execution else {
            continue;
        };
        if step.ambiguous_selection && !step.fan_out_selections.is_empty() {
            if saw_untargeted {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "workspace build execution step '{}' mixes targeted and untargeted members",
                        requested_step
                    ),
                ));
            }
            for selection in &step.fan_out_selections {
                if !selections.contains(selection) {
                    selections.push(selection.clone());
                }
            }
            match resolved {
                None => resolved = Some(execution_kind),
                Some(current) if current == execution_kind => {}
                Some(current) => {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "workspace build execution step '{}' resolves to incompatible execution kinds: {:?} and {:?}",
                            requested_step, current, execution_kind
                        ),
                    ));
                }
            }
            continue;
        }
        if step.ambiguous_selection {
            let resolved = if step.available_models.is_empty() {
                "unknown".to_string()
            } else {
                step.available_models
                    .iter()
                    .map(|model| model.as_str())
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "workspace build execution step '{}' matches multiple artifacts and requires an explicit named step; resolved model(s): {}",
                    requested_step, resolved
                ),
            ));
        }
        match &step.selection {
            Some(selection) => {
                if saw_untargeted {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "workspace build execution step '{}' mixes targeted and untargeted members",
                            requested_step
                        ),
                    ));
                }
                if !selections.contains(selection) {
                    selections.push(selection.clone());
                }
            }
            None => {
                if !selections.is_empty() {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "workspace build execution step '{}' mixes targeted and untargeted members",
                            requested_step
                        ),
                    ));
                }
                saw_untargeted = true;
            }
        }
        match resolved {
            None => resolved = Some(execution_kind),
            Some(current) if current == execution_kind => {}
            Some(current) => {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "workspace build execution step '{}' resolves to incompatible execution kinds: {:?} and {:?}",
                        requested_step, current, execution_kind
                    ),
                ))
            }
        }
    }

    resolved
        .map(|execution| ResolvedWorkspaceStepExecution {
            execution,
            selections,
        })
        .ok_or_else(|| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("workspace build execution does not support step '{requested_step}'"),
            )
        })
}

fn unknown_workspace_build_step_error(
    requested_step: &str,
    route: &FrontendWorkspaceBuildRoute,
    member_plans: &[FrontendMemberExecutionPlan],
) -> FrontendError {
    let members = route
        .members
        .iter()
        .map(|member| member.package_name.as_str())
        .collect::<Vec<_>>();

    if matches!(requested_step, "build" | "run" | "test")
        && declares_no_runnable_artifact(member_plans)
    {
        return FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "workspace members {} declare no executable or test artifact, so there \
                 is no default '{requested_step}' step to run. Name an explicit step with \
                 '--step <NAME>', add an executable/test artifact, or use 'fol code check'",
                members.join(", ")
            ),
        );
    }

    let known_steps = render_known_workspace_steps(member_plans);
    FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!(
            "workspace build execution does not define step '{requested_step}' for workspace members: {}. known steps: {}",
            members.join(", "),
            known_steps
        ),
    )
}

/// Whether the route offers no step that builds or runs something.
///
/// `synthesized_default_steps` emits `build`/`run` for executables and `test`
/// for tests, so their total absence means the graph declares neither. That is
/// the library-only case, and it is a different failure from asking for a step
/// nobody defined.
fn declares_no_runnable_artifact(member_plans: &[FrontendMemberExecutionPlan]) -> bool {
    !member_plans.iter().any(|plan| {
        plan.steps.iter().any(|step| {
            matches!(
                step.default_kind,
                Some(fol_package::BuildDefaultStepKind::Build)
                    | Some(fol_package::BuildDefaultStepKind::Run)
                    | Some(fol_package::BuildDefaultStepKind::Test)
            )
        })
    })
}

fn render_known_workspace_steps(member_plans: &[FrontendMemberExecutionPlan]) -> String {
    let mut rendered = member_plans
        .iter()
        .flat_map(|plan| plan.steps.iter())
        .map(render_step_catalog_entry)
        .collect::<Vec<_>>();
    rendered.sort();
    rendered.dedup();
    rendered.join(", ")
}

fn render_step_catalog_entry(step: &FrontendMemberPlannedStep) -> String {
    let mut rendered = step.name.clone();
    if let Some(default_kind) = step.default_kind {
        rendered.push_str(&format!(" [default:{}]", default_kind.as_str()));
    }
    if let Some(selection) = step.selection.as_ref() {
        rendered.push_str(&format!(" [artifact:{}]", selection.label));
    }
    if !step.available_models.is_empty() {
        let models = step
            .available_models
            .iter()
            .map(|model| model.as_str())
            .collect::<Vec<_>>()
            .join(",");
        rendered.push_str(&format!(" [models:{models}]"));
    }
    if let Some(description) = step.description.as_deref() {
        rendered.push_str(&format!(" - {description}"));
    }
    rendered
}
