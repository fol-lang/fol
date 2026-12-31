use crate::codegen::{CodegenRequest, GeneratedFileInstallProjection, SystemToolRequest};
use crate::dependency::{
    DependencyArtifactSurfaceSet, DependencyBuildHandle, DependencyDirSurfaceSet,
    DependencyFileSurfaceSet, DependencyGeneratedOutputSurfaceSet, DependencyModuleSurfaceSet,
    DependencyPathSurfaceSet, DependencyStepSurfaceSet,
};
use crate::graph::BuildGraph;
use crate::graph::BuildOptionKind;

use super::types::{
    validate_build_name, AddModuleRequest, BuildApiError, BuildArtifactHandle, BuildCImportRequest,
    CopyFileRequest, DependencyHandle, DependencyRequest, ExecutableRequest, GeneratedFileHandle,
    InstallArtifactRequest, InstallDirRequest, InstallFileRequest, InstallHandle, ModuleHandle,
    OutputHandle, OutputHandleKind, OutputHandleLocator, RunHandle, RunRequest,
    SharedLibraryRequest, StandardOptimizeOption, StandardOptimizeRequest, StandardTargetOption,
    StandardTargetRequest, StaticLibraryRequest, StepHandle, StepRequest, TestArtifactRequest,
    UserOption, UserOptionRequest, WriteFileRequest,
};

#[derive(Debug)]
pub struct BuildApi<'a> {
    graph: &'a mut BuildGraph,
    install_prefix: String,
}

impl<'a> BuildApi<'a> {
    pub fn new(graph: &'a mut BuildGraph) -> Self {
        Self {
            graph,
            install_prefix: "$prefix".to_string(),
        }
    }

    pub fn with_install_prefix(
        graph: &'a mut BuildGraph,
        install_prefix: impl Into<String>,
    ) -> Self {
        Self {
            graph,
            install_prefix: install_prefix.into(),
        }
    }

    pub fn graph(&self) -> &BuildGraph {
        self.graph
    }

    pub fn graph_mut(&mut self) -> &mut BuildGraph {
        self.graph
    }

    pub fn standard_target(&mut self, request: StandardTargetRequest) -> StandardTargetOption {
        let option_id = self
            .graph
            .add_option(BuildOptionKind::Target, request.name.clone());
        StandardTargetOption {
            id: option_id,
            name: request.name,
            default: request.default,
        }
    }

    pub fn standard_optimize(
        &mut self,
        request: StandardOptimizeRequest,
    ) -> StandardOptimizeOption {
        let option_id = self
            .graph
            .add_option(BuildOptionKind::Optimize, request.name.clone());
        StandardOptimizeOption {
            id: option_id,
            name: request.name,
            default: request.default,
        }
    }

    pub fn option(&mut self, request: UserOptionRequest) -> UserOption {
        let option_id = self.graph.add_option(request.kind, request.name.clone());
        UserOption {
            id: option_id,
            name: request.name,
            kind: request.kind,
            default: request.default,
        }
    }

    pub fn add_exe(
        &mut self,
        request: ExecutableRequest,
    ) -> Result<BuildArtifactHandle, BuildApiError> {
        self.add_named_artifact(request, crate::graph::BuildArtifactKind::Executable)
    }

    pub fn add_static_lib(
        &mut self,
        request: StaticLibraryRequest,
    ) -> Result<BuildArtifactHandle, BuildApiError> {
        self.add_named_artifact(
            ExecutableRequest {
                name: request.name,
                root_module: request.root_module,
                fol_model: request.fol_model,
                target: request.target,
                optimize: request.optimize,
                board: None,
            },
            crate::graph::BuildArtifactKind::StaticLibrary,
        )
    }

    pub fn add_shared_lib(
        &mut self,
        request: SharedLibraryRequest,
    ) -> Result<BuildArtifactHandle, BuildApiError> {
        self.add_named_artifact(
            ExecutableRequest {
                name: request.name,
                root_module: request.root_module,
                fol_model: request.fol_model,
                target: request.target,
                optimize: request.optimize,
                board: None,
            },
            crate::graph::BuildArtifactKind::SharedLibrary,
        )
    }

    pub fn add_test(
        &mut self,
        request: TestArtifactRequest,
    ) -> Result<BuildArtifactHandle, BuildApiError> {
        self.add_named_artifact(
            ExecutableRequest {
                name: request.name,
                root_module: request.root_module,
                fol_model: request.fol_model,
                target: request.target,
                optimize: request.optimize,
                board: None,
            },
            crate::graph::BuildArtifactKind::Test,
        )
    }

    fn add_named_artifact(
        &mut self,
        request: ExecutableRequest,
        kind: crate::graph::BuildArtifactKind,
    ) -> Result<BuildArtifactHandle, BuildApiError> {
        let ExecutableRequest {
            name,
            root_module,
            fol_model,
            target,
            optimize,
            board,
        } = request;
        validate_build_name(&name).map_err(super::types::BuildApiError::InvalidName)?;
        if self
            .graph
            .artifacts()
            .iter()
            .any(|artifact| artifact.kind == kind && artifact.name == name)
        {
            return Err(BuildApiError::InvalidArtifactConfig(format!(
                "{} '{name}' is declared twice; both would be written to the same file, so give one another name",
                kind.label()
            )));
        }
        let root_module = literal_artifact_config(root_module, "root")?;
        if root_module.trim().is_empty() {
            return Err(BuildApiError::InvalidArtifactConfig(
                "artifact root must not be empty".to_string(),
            ));
        }
        let target = match target {
            Some(value) => {
                let raw = literal_artifact_config(value, "target")?;
                fol_types::ResolvedTarget::resolve(&raw)
                    .map_err(|error| BuildApiError::InvalidArtifactConfig(error.to_string()))?
            }
            None => fol_types::ResolvedTarget::host()
                .map_err(|error| BuildApiError::InvalidArtifactConfig(error.to_string()))?,
        };
        let optimize = match optimize {
            Some(value) => {
                let raw = literal_artifact_config(value, "optimize")?;
                crate::option::BuildOptimizeMode::parse(&raw).ok_or_else(|| {
                    BuildApiError::InvalidArtifactConfig(format!(
                        "unsupported artifact optimize mode '{raw}'"
                    ))
                })?
            }
            None => crate::option::BuildOptimizeMode::Debug,
        };
        if let Some(board) = board {
            if target.as_str() != board.rust_target_triple() {
                return Err(BuildApiError::InvalidArtifactConfig(format!(
                    "board '{}' requires target '{}', not '{}'",
                    board.as_str(),
                    board.rust_target_triple(),
                    target.as_str()
                )));
            }
            if fol_model != crate::artifact::BuildArtifactFolModel::Core {
                return Err(BuildApiError::InvalidArtifactConfig(format!(
                    "board '{}' requires fol_model = \"core\"",
                    board.as_str()
                )));
            }
            if !matches!(
                optimize,
                crate::option::BuildOptimizeMode::Debug
                    | crate::option::BuildOptimizeMode::ReleaseSafe
            ) {
                return Err(BuildApiError::InvalidArtifactConfig(format!(
                    "board '{}' supports only debug and release-safe",
                    board.as_str()
                )));
            }
        } else if target.execution() == fol_types::TargetExecution::Freestanding {
            if !(target.supports_freestanding_c_archive()
                && kind == crate::graph::BuildArtifactKind::StaticLibrary
                && fol_model == crate::artifact::BuildArtifactFolModel::Core
                && matches!(
                    optimize,
                    crate::option::BuildOptimizeMode::Debug
                        | crate::option::BuildOptimizeMode::ReleaseSafe
                ))
            {
                let archive = if target.supports_freestanding_c_archive() {
                    " or a core static C library with debug or release-safe"
                } else {
                    ""
                };
                return Err(BuildApiError::InvalidArtifactConfig(format!(
                    "target '{}' requires an executable with an explicit board{archive}",
                    target.as_str()
                )));
            }
        } else if target.arch() == fol_types::TargetArch::Wasm
            && !matches!(
                kind,
                crate::graph::BuildArtifactKind::Executable | crate::graph::BuildArtifactKind::Test
            )
        {
            return Err(BuildApiError::InvalidArtifactConfig(format!(
                "target '{}' builds executables; export routines from one with add_abi_export",
                target.as_str()
            )));
        }
        let module_id = self
            .graph
            .add_module(crate::graph::BuildModuleKind::Source, root_module.clone());
        let artifact_id = self.graph.add_configured_artifact(
            kind,
            name,
            root_module,
            fol_model,
            target,
            optimize,
        );
        self.graph
            .artifact_mut(artifact_id)
            .expect("artifact was just added")
            .board = board;
        self.graph.add_artifact_module_input(artifact_id, module_id);
        Ok(BuildArtifactHandle {
            artifact_id,
            root_module_id: module_id,
        })
    }

    pub fn add_c_import(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        request: BuildCImportRequest,
    ) -> Result<crate::graph::BuildCImportAttachment, BuildApiError> {
        self.reject_board_artifact_action(artifact_id, "attach a C import to")?;
        if crate::graph::pkg_config_header_reference(&request.header.relative_path).is_none() {
            validate_c_import_source_path("header", &request.header.relative_path)?;
        }
        for extra in &request.extra_headers {
            if crate::graph::pkg_config_header_reference(extra).is_none() {
                validate_c_import_source_path("extra_headers", extra)?;
            }
        }
        if crate::graph::dependency_file_reference(&request.provider.relative_path).is_none()
            && crate::graph::pkg_config_library_reference(&request.provider.relative_path).is_none()
        {
            validate_c_import_source_path("provider", &request.provider.relative_path)?;
        }
        for root in &request.include_roots {
            validate_c_import_source_path("include_roots", root)?;
        }
        self.graph
            .add_c_import(
                artifact_id,
                crate::graph::BuildCImportDeclaration {
                    alias: request.alias,
                    header: request.header.relative_path,
                    extra_headers: request.extra_headers,
                    provider: request.provider.relative_path,
                    provider_kind: Some(request.provider_kind),
                    overlay: request.overlay,
                    target: request.target,
                    dialect: request.dialect,
                    compiler: request.compiler,
                    sysroot: request.sysroot,
                    include_roots: request.include_roots,
                    system_include_roots: request.system_include_roots,
                    system_headers: request.system_headers,
                    library_paths: request.library_paths,
                    provider_dependencies: request.provider_dependencies,
                    defines: request.defines,
                    source_package_root: None,
                },
            )
            .map_err(|error| BuildApiError::InvalidArtifactConfig(error.to_string()))
    }

    pub fn step(&mut self, request: StepRequest) -> Result<StepHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let step_id = self.graph.add_step(
            crate::graph::BuildStepKind::Default,
            request.name.clone(),
            request.description.clone(),
        );
        for dependency in request.depends_on {
            self.graph.add_step_dependency(step_id, dependency);
        }
        Ok(StepHandle {
            step_id,
            name: request.name,
        })
    }

    pub fn add_run(&mut self, request: RunRequest) -> Result<RunHandle, BuildApiError> {
        self.reject_board_artifact_action(request.artifact.artifact_id, "run")?;
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let step_id = self
            .graph
            .add_step(crate::graph::BuildStepKind::Run, request.name, None);
        for dependency in request.depends_on {
            self.graph.add_step_dependency(step_id, dependency);
        }
        Ok(RunHandle {
            step_id,
            artifact_id: request.artifact.artifact_id,
        })
    }

    pub fn install(
        &mut self,
        request: InstallArtifactRequest,
    ) -> Result<InstallHandle, BuildApiError> {
        self.reject_board_artifact_action(request.artifact.artifact_id, "install")?;
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let destination =
            self.project_artifact_install_destination(request.artifact.artifact_id)?;
        self.reject_shared_destination(request.artifact.artifact_id, &destination)?;
        let step_id = self.graph.add_step(
            crate::graph::BuildStepKind::Install,
            request.name.clone(),
            None,
        );
        for dependency in &request.depends_on {
            self.graph.add_step_dependency(step_id, *dependency);
        }
        let install_id = self.graph.add_install_with_target(
            crate::graph::BuildInstallKind::Artifact,
            request.name.clone(),
            Some(crate::graph::BuildInstallTarget::Artifact(
                request.artifact.artifact_id,
            )),
            destination,
        );
        Ok(InstallHandle {
            install_id,
            step_id,
            name: request.name,
        })
    }

    /// Two artifacts installed as one file would leave only the last of them.
    fn reject_shared_destination(
        &self,
        artifact_id: crate::graph::BuildArtifactId,
        destination: &str,
    ) -> Result<(), BuildApiError> {
        let other = self.graph.installs().iter().find_map(|install| {
            let Some(crate::graph::BuildInstallTarget::Artifact(other)) = install.target else {
                return None;
            };
            (other != artifact_id && install.projected_destination == destination)
                .then(|| self.graph.artifact(other))
                .flatten()
        });
        let (Some(other), Some(artifact)) = (other, self.graph.artifact(artifact_id)) else {
            return Ok(());
        };
        Err(BuildApiError::InvalidArtifactConfig(format!(
            "{} '{}' and {} '{}' are both installed as '{destination}'; give one another name",
            other.kind.label(),
            other.name,
            artifact.kind.label(),
            artifact.name
        )))
    }

    fn reject_board_artifact_action(
        &self,
        artifact_id: crate::graph::BuildArtifactId,
        action: &str,
    ) -> Result<(), BuildApiError> {
        if let Some(board) = self
            .graph
            .artifact(artifact_id)
            .and_then(|artifact| artifact.board)
        {
            Err(BuildApiError::InvalidArtifactConfig(format!(
                "cannot {action} board artifact '{}'",
                board.as_str()
            )))
        } else {
            Ok(())
        }
    }

    pub fn install_file(
        &mut self,
        request: InstallFileRequest,
    ) -> Result<InstallHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let destination = self.project_prefixed_path(&request.path)?;
        let step_id = self.graph.add_step(
            crate::graph::BuildStepKind::Install,
            request.name.clone(),
            None,
        );
        for dependency in &request.depends_on {
            self.graph.add_step_dependency(step_id, *dependency);
        }
        let generated = self
            .graph
            .add_generated_file(crate::graph::BuildGeneratedFileKind::Copy, request.path);
        let install_id = self.graph.add_install_with_target(
            crate::graph::BuildInstallKind::File,
            request.name.clone(),
            Some(crate::graph::BuildInstallTarget::GeneratedFile(generated)),
            destination,
        );
        Ok(InstallHandle {
            install_id,
            step_id,
            name: request.name,
        })
    }

    pub fn install_generated_file(
        &mut self,
        name: impl Into<String>,
        generated_file_id: crate::graph::BuildGeneratedFileId,
    ) -> Result<InstallHandle, BuildApiError> {
        let name = name.into();
        validate_build_name(&name).map_err(super::types::BuildApiError::InvalidName)?;
        let destination = self.project_generated_install_destination(generated_file_id)?;
        let step_id = self
            .graph
            .add_step(crate::graph::BuildStepKind::Install, name.clone(), None);
        let install_id = self.graph.add_install_with_target(
            crate::graph::BuildInstallKind::File,
            name.clone(),
            Some(crate::graph::BuildInstallTarget::GeneratedFile(
                generated_file_id,
            )),
            destination,
        );
        Ok(InstallHandle {
            install_id,
            step_id,
            name,
        })
    }

    pub fn install_generated_dir(
        &mut self,
        name: impl Into<String>,
        generated_file_id: crate::graph::BuildGeneratedFileId,
    ) -> Result<InstallHandle, BuildApiError> {
        let name = name.into();
        validate_build_name(&name).map_err(super::types::BuildApiError::InvalidName)?;
        let destination = self.project_generated_install_destination(generated_file_id)?;
        let step_id = self
            .graph
            .add_step(crate::graph::BuildStepKind::Install, name.clone(), None);
        let install_id = self.graph.add_install_with_target(
            crate::graph::BuildInstallKind::Directory,
            name.clone(),
            Some(crate::graph::BuildInstallTarget::GeneratedFile(
                generated_file_id,
            )),
            destination,
        );
        Ok(InstallHandle {
            install_id,
            step_id,
            name,
        })
    }

    pub fn write_file(&mut self, request: WriteFileRequest) -> Result<OutputHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let generated_file_id = self.graph.add_generated_file_with_payload(
            crate::graph::BuildGeneratedFileKind::Write,
            request.path,
            Some(request.contents),
            None,
        );
        Ok(OutputHandle {
            kind: OutputHandleKind::WrittenFile,
            locator: OutputHandleLocator::GeneratedFile(generated_file_id),
        })
    }

    pub fn copy_file(&mut self, request: CopyFileRequest) -> Result<OutputHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let generated_file_id = self.graph.add_generated_file_with_payload(
            crate::graph::BuildGeneratedFileKind::Copy,
            request.destination_path,
            None,
            Some(request.source_path),
        );
        Ok(OutputHandle {
            kind: OutputHandleKind::CopiedFile,
            locator: OutputHandleLocator::GeneratedFile(generated_file_id),
        })
    }

    pub fn add_system_tool(
        &mut self,
        request: SystemToolRequest,
    ) -> Result<Vec<GeneratedFileHandle>, BuildApiError> {
        validate_build_name(&request.tool.replace('_', "-"))
            .map_err(super::types::BuildApiError::InvalidName)?;
        Ok(request
            .outputs
            .into_iter()
            .map(|output| GeneratedFileHandle {
                generated_file_id: self.graph.add_generated_file(
                    crate::graph::BuildGeneratedFileKind::CaptureOutput,
                    output,
                ),
            })
            .collect())
    }

    pub fn add_system_tool_dir(
        &mut self,
        request: SystemToolRequest,
    ) -> Result<GeneratedFileHandle, BuildApiError> {
        validate_build_name(&request.tool.replace('_', "-"))
            .map_err(super::types::BuildApiError::InvalidName)?;
        let output = request
            .outputs
            .into_iter()
            .next()
            .unwrap_or_else(|| "generated-dir".to_string());
        Ok(GeneratedFileHandle {
            generated_file_id: self
                .graph
                .add_generated_file(crate::graph::BuildGeneratedFileKind::GeneratedDir, output),
        })
    }

    pub fn add_codegen(
        &mut self,
        request: CodegenRequest,
    ) -> Result<GeneratedFileHandle, BuildApiError> {
        let generated_file_id = self
            .graph
            .add_generated_file(crate::graph::BuildGeneratedFileKind::Write, request.output);
        Ok(GeneratedFileHandle { generated_file_id })
    }

    pub fn add_codegen_dir(
        &mut self,
        request: CodegenRequest,
    ) -> Result<GeneratedFileHandle, BuildApiError> {
        let generated_file_id = self.graph.add_generated_file(
            crate::graph::BuildGeneratedFileKind::GeneratedDir,
            request.output,
        );
        Ok(GeneratedFileHandle { generated_file_id })
    }

    pub fn project_install_file(
        &mut self,
        projection: GeneratedFileInstallProjection,
    ) -> Result<InstallHandle, BuildApiError> {
        self.install_file(InstallFileRequest {
            name: projection.install_name,
            path: projection.install_path,
            depends_on: Vec::new(),
        })
    }

    pub fn install_dir(
        &mut self,
        request: InstallDirRequest,
    ) -> Result<InstallHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let destination = self.project_prefixed_path(&request.path)?;
        let step_id = self.graph.add_step(
            crate::graph::BuildStepKind::Install,
            request.name.clone(),
            None,
        );
        for dependency in &request.depends_on {
            self.graph.add_step_dependency(step_id, *dependency);
        }
        let install_id = self.graph.add_install_with_target(
            crate::graph::BuildInstallKind::Directory,
            request.name.clone(),
            Some(crate::graph::BuildInstallTarget::DirectoryPath(
                request.path.clone(),
            )),
            destination,
        );
        Ok(InstallHandle {
            install_id,
            step_id,
            name: request.name,
        })
    }

    fn project_prefixed_path(&self, relative_path: &str) -> Result<String, BuildApiError> {
        if relative_path.is_empty() {
            return Ok(self.install_prefix.clone());
        }
        if relative_path.split(['/', '\\']).any(|part| part == "..") {
            return Err(BuildApiError::InvalidArtifactConfig(format!(
                "install path '{relative_path}' escapes the install prefix"
            )));
        }
        let normalized =
            crate::action_graph::canonical_relative_path(relative_path).map_err(|reason| {
                BuildApiError::InvalidArtifactConfig(format!(
                    "invalid install path '{relative_path}': {reason}"
                ))
            })?;
        Ok(format!(
            "{}/{}",
            self.install_prefix.trim_end_matches('/'),
            normalized
        ))
    }

    fn project_generated_install_destination(
        &self,
        generated_file_id: crate::graph::BuildGeneratedFileId,
    ) -> Result<String, BuildApiError> {
        let relative_path = self
            .graph
            .generated_files()
            .get(generated_file_id.index())
            .map(|generated| generated.name.as_str())
            .unwrap_or("");
        self.project_prefixed_path(relative_path)
    }

    fn project_artifact_install_destination(
        &self,
        artifact_id: crate::graph::BuildArtifactId,
    ) -> Result<String, BuildApiError> {
        let Some(artifact) = self.graph.artifacts().get(artifact_id.index()) else {
            return Ok(self.install_prefix.clone());
        };
        let role = match artifact.kind {
            crate::graph::BuildArtifactKind::Executable => crate::plan::OutputRole::Executable,
            crate::graph::BuildArtifactKind::Test => crate::plan::OutputRole::TestExecutable,
            crate::graph::BuildArtifactKind::StaticLibrary => {
                crate::plan::OutputRole::StaticArchive
            }
            crate::graph::BuildArtifactKind::SharedLibrary => {
                crate::plan::OutputRole::SharedLibrary
            }
            crate::graph::BuildArtifactKind::Object => crate::plan::OutputRole::Object,
        };
        let destination =
            crate::plan::install_destination_for_role(role, &artifact.name, &artifact.target)
                .unwrap_or_else(|| format!("lib/{}", artifact.name));
        self.project_prefixed_path(&destination)
    }

    pub fn add_module(&mut self, request: AddModuleRequest) -> Result<ModuleHandle, BuildApiError> {
        validate_build_name(&request.name).map_err(super::types::BuildApiError::InvalidName)?;
        let module_id = self
            .graph
            .add_module(crate::graph::BuildModuleKind::Source, request.root_module);
        Ok(ModuleHandle {
            module_id,
            name: request.name,
        })
    }

    pub fn artifact_link(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        linked_id: crate::graph::BuildArtifactId,
    ) {
        self.graph.add_artifact_link(artifact_id, linked_id);
    }

    pub fn artifact_link_system_library(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        request: crate::native::SystemLibraryRequest,
    ) {
        self.graph
            .add_artifact_system_library(artifact_id, &request);
    }

    pub fn artifact_import(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        module_id: crate::graph::BuildModuleId,
    ) {
        self.graph
            .add_artifact_module_import(artifact_id, module_id);
    }

    pub fn artifact_add_asm(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        relative_path: String,
    ) {
        self.graph
            .add_artifact_asm_source(artifact_id, relative_path);
    }

    pub fn artifact_add_generated(
        &mut self,
        artifact_id: crate::graph::BuildArtifactId,
        generated_file_id: crate::graph::BuildGeneratedFileId,
    ) {
        self.graph
            .add_artifact_generated_file_input(artifact_id, generated_file_id);
    }

    pub fn run_add_arg(
        &mut self,
        step_id: crate::graph::BuildStepId,
        arg: crate::graph::BuildRunArg,
    ) {
        self.graph.run_config_mut(step_id).args.push(arg);
    }

    pub fn run_capture_stdout(
        &mut self,
        step_id: crate::graph::BuildStepId,
        output_name: impl Into<String>,
    ) -> OutputHandle {
        let generated_file_id = self.graph.add_generated_file(
            crate::graph::BuildGeneratedFileKind::CaptureOutput,
            output_name,
        );
        self.graph.run_config_mut(step_id).capture_stdout = Some(generated_file_id);
        OutputHandle {
            kind: OutputHandleKind::CapturedStdout,
            locator: OutputHandleLocator::GeneratedFile(generated_file_id),
        }
    }

    pub fn run_set_env(
        &mut self,
        step_id: crate::graph::BuildStepId,
        key: impl Into<String>,
        value: impl Into<String>,
    ) {
        self.graph
            .run_config_mut(step_id)
            .env
            .push((key.into(), value.into()));
    }

    pub fn step_attach(
        &mut self,
        step_id: crate::graph::BuildStepId,
        generated_file_id: crate::graph::BuildGeneratedFileId,
    ) {
        self.graph.add_step_attachment(step_id, generated_file_id);
    }

    pub fn dependency(
        &mut self,
        request: DependencyRequest,
    ) -> Result<DependencyHandle, BuildApiError> {
        validate_build_name(&request.alias).map_err(super::types::BuildApiError::InvalidName)?;
        let alias = request.alias;
        let source_kind = request.source_kind;
        let package = request.package;
        let evaluation_mode = request.evaluation_mode;
        let surface = request.surface;
        let module_id = self.graph.add_module(
            crate::graph::BuildModuleKind::Imported,
            format!("{alias}:{}:{package}", source_kind.as_str()),
        );
        Ok(DependencyHandle {
            alias: alias.clone(),
            package: package.clone(),
            root_module_id: module_id,
            evaluation_mode,
            build: DependencyBuildHandle { alias, package },
            modules: surface
                .as_ref()
                .map(|surface| DependencyModuleSurfaceSet {
                    modules: surface.modules.clone(),
                })
                .unwrap_or_default(),
            artifacts: surface
                .as_ref()
                .map(|surface| DependencyArtifactSurfaceSet {
                    artifacts: surface.artifacts.clone(),
                })
                .unwrap_or_default(),
            steps: surface
                .as_ref()
                .map(|surface| DependencyStepSurfaceSet {
                    steps: surface.steps.clone(),
                })
                .unwrap_or_default(),
            files: surface
                .as_ref()
                .map(|surface| DependencyFileSurfaceSet {
                    files: surface.files.clone(),
                })
                .unwrap_or_default(),
            dirs: surface
                .as_ref()
                .map(|surface| DependencyDirSurfaceSet {
                    dirs: surface.dirs.clone(),
                })
                .unwrap_or_default(),
            paths: surface
                .as_ref()
                .map(|surface| DependencyPathSurfaceSet {
                    paths: surface.paths.clone(),
                })
                .unwrap_or_default(),
            generated_outputs: surface
                .as_ref()
                .map(|surface| DependencyGeneratedOutputSurfaceSet {
                    generated_outputs: surface.generated_outputs.clone(),
                })
                .unwrap_or_default(),
        })
    }
}

fn validate_c_import_source_path(field: &str, path: &str) -> Result<(), BuildApiError> {
    if path.trim().is_empty() {
        return Err(BuildApiError::InvalidArtifactConfig(format!(
            "C import {field} path must not be empty"
        )));
    }
    let bytes = path.as_bytes();
    let has_windows_drive_prefix =
        bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    if std::path::Path::new(path).is_absolute()
        || path.starts_with('/')
        || path.starts_with('\\')
        || has_windows_drive_prefix
    {
        return Err(BuildApiError::InvalidArtifactConfig(format!(
            "C import {field} path '{path}' must be relative to the package root"
        )));
    }
    if path.split(['/', '\\']).any(|component| component == "..") {
        return Err(BuildApiError::InvalidArtifactConfig(format!(
            "C import {field} path '{path}' must not traverse outside the package root"
        )));
    }
    if matches!(path, "$dep" | "$dep/") || path.starts_with("$dep/") || path.starts_with("$dep\\") {
        return Err(BuildApiError::InvalidArtifactConfig(
            if field == "provider" {
                format!(
                    "C import provider '{path}' is not a dependency file; name one as \
                 $dep/<alias>/<export>, where both match [a-z][a-z0-9_-]*"
                )
            } else {
                format!("C import {field} must be a local source-file path, not a dependency path")
            },
        ));
    }
    if matches!(path, "$pkg_config" | "$pkg_config/")
        || path.starts_with("$pkg_config/")
        || path.starts_with("$pkg_config\\")
    {
        return Err(BuildApiError::InvalidArtifactConfig(format!(
            "C import {field} '{path}' is not a valid pkg-config reference"
        )));
    }
    Ok(())
}

fn literal_artifact_config(
    value: crate::api::BuildArtifactConfigValue,
    field: &str,
) -> Result<String, BuildApiError> {
    match value {
        crate::api::BuildArtifactConfigValue::Literal(value) => Ok(value),
        crate::api::BuildArtifactConfigValue::OptionRef { name, .. } => {
            Err(BuildApiError::InvalidArtifactConfig(format!(
                "artifact {field} option '{name}' was not resolved before graph construction"
            )))
        }
    }
}
