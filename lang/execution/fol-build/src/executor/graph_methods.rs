use crate::api::{
    CopyFileRequest, DependencyRequest, ExecutableRequest, InstallDirRequest, InstallFileRequest,
    SharedLibraryRequest, StaticLibraryRequest, TestArtifactRequest, WriteFileRequest,
};
use crate::api::{PathHandleClass, PathHandleProvenance};
use crate::artifact::BuildArtifactFolModel;
use crate::codegen::{CodegenRequest, SystemToolRequest};
use crate::eval::{
    BuildEvaluationError, BuildEvaluationErrorKind, BuildEvaluationInstallArtifactRequest,
    BuildEvaluationOperation, BuildEvaluationOperationKind, BuildEvaluationRunRequest,
    BuildEvaluationStepRequest,
};
use crate::graph::BuildArtifactKind;
use crate::native::{NativeLinkMode, SystemLibraryRequest};
use crate::runtime::{BuildRuntimeGeneratedFile, BuildRuntimeGeneratedFileKind};
use fol_parser::ast::AstNode;

use super::core::{is_valid_identifier, BuildBodyExecutor};
use super::option_helpers::{
    build_option_kind, option_exec_value, parse_option_default, parse_option_kind,
};
use super::types::{ExecArtifact, ExecValue};

impl BuildBodyExecutor {
    fn resolve_source_file_config(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
        field_name: &str,
    ) -> Result<String, BuildEvaluationError> {
        let field = fields
            .iter()
            .find(|field| field.name == field_name)
            .ok_or_else(|| {
                BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!("{method} config is invalid: missing '{field_name}'"),
                )
            })?;
        match &field.value {
            AstNode::Identifier { name, .. } => match self.scope.get(name.as_str()) {
                Some(ExecValue::SourceFile { path, .. }) => Ok(path.clone()),
                Some(ExecValue::SourceDir { .. }) => Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!(
                        "{method} config is invalid: '{field_name}' must be a source-file handle, not a source-dir handle"
                    ),
                )),
                Some(ExecValue::GeneratedFile { .. }) => Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!(
                        "{method} config is invalid: '{field_name}' must be a source-file handle, not a generated-output handle"
                    ),
                )),
                _ => Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!(
                        "{method} config is invalid: '{field_name}' must be a source-file handle"
                    ),
                )),
            },
            _ => Err(BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!("{method} config is invalid: '{field_name}' must be a source-file handle"),
            )),
        }
    }

    pub(super) fn eval_graph_method(
        &mut self,
        method: &str,
        args: &[AstNode],
    ) -> Result<Option<ExecValue>, BuildEvaluationError> {
        let origin = self.current_origin.clone();

        match method {
            "standard_target" => {
                let name = match args {
                    [] => "target".to_string(),
                    [arg] => self
                        .resolve_string(arg)
                        .ok_or_else(|| self.unsupported(method))?,
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::StandardTarget(
                        crate::api::StandardTargetRequest::new(name.clone()),
                    ),
                });
                Ok(Some(ExecValue::Target(name)))
            }

            "standard_optimize" => {
                let name = match args {
                    [] => "optimize".to_string(),
                    [arg] => self
                        .resolve_string(arg)
                        .ok_or_else(|| self.unsupported(method))?,
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::StandardOptimize(
                        crate::api::StandardOptimizeRequest::new(name.clone()),
                    ),
                });
                Ok(Some(ExecValue::Optimize(name)))
            }

            "option" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| self.unsupported(method))?;
                if !is_valid_identifier(&name) {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!(
                            "invalid option name '{}': names must match [a-z][a-z0-9_-]*",
                            name
                        ),
                    ));
                }
                let kind_str = self
                    .resolve_field_string(fields, "kind")
                    .ok_or_else(|| self.unsupported(method))?;
                let kind = parse_option_kind(&kind_str).ok_or_else(|| self.unsupported(method))?;
                let default = parse_option_default(kind, fields, |f| self.resolve_string(f));
                if fields.iter().any(|field| field.name == "default") && default.is_none() {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!(
                            "option '{}' has an invalid default for declared kind '{}'",
                            name, kind_str
                        ),
                    ));
                }
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::Option(crate::api::UserOptionRequest {
                        name: name.clone(),
                        kind: build_option_kind(kind),
                        default,
                    }),
                });
                Ok(Some(option_exec_value(kind, name)))
            }

            "add_exe" | "add_static_lib" | "add_shared_lib" | "add_test" => {
                self.eval_artifact_method(method, args, origin)
            }

            "step" => {
                let name = args
                    .first()
                    .and_then(|a| self.resolve_string(a))
                    .ok_or_else(|| self.unsupported(method))?;
                if !is_valid_identifier(&name) {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!(
                            "invalid step name '{}': names must match [a-z][a-z0-9_-]*",
                            name
                        ),
                    ));
                }
                let (description, depends_on_start) = match args.get(1) {
                    Some(arg) => match self.resolve_string(arg) {
                        Some(description) => (Some(description), 2usize),
                        None => (None, 1usize),
                    },
                    None => (None, 1usize),
                };
                let depends_on = args
                    .iter()
                    .skip(depends_on_start)
                    .filter_map(|a| self.resolve_step_ref(a))
                    .collect::<Vec<_>>();
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::Step(BuildEvaluationStepRequest {
                        name: name.clone(),
                        description,
                        depends_on,
                    }),
                });
                Ok(Some(ExecValue::Step { name }))
            }

            "add_run" => {
                let (step_name, artifact) = match args {
                    [artifact_arg] => {
                        let artifact = self
                            .resolve_artifact_ref(artifact_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        let step_name = if self.next_run_index == 0 {
                            "run".to_string()
                        } else {
                            self.artifact_step_name("run", &artifact)
                        };
                        self.next_run_index += 1;
                        (step_name, artifact.reference())
                    }
                    [name_arg, artifact_arg, ..] => {
                        let step_name = self
                            .resolve_string(name_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        let artifact = self
                            .resolve_artifact_ref(artifact_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        (step_name, artifact.reference())
                    }
                    _ => return Err(self.unsupported(method)),
                };
                self.output
                    .run_steps
                    .insert(step_name.clone(), artifact.clone());
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddRun(BuildEvaluationRunRequest {
                        name: step_name.clone(),
                        artifact,
                        depends_on: Vec::new(),
                    }),
                });
                Ok(Some(ExecValue::Run { name: step_name }))
            }

            "install" => {
                let (step_name, artifact) = match args {
                    [artifact_arg] => {
                        let artifact = self
                            .resolve_artifact_ref(artifact_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        let step_name = if self.next_install_index == 0 {
                            "install".to_string()
                        } else {
                            self.artifact_step_name("install", &artifact)
                        };
                        self.next_install_index += 1;
                        (step_name, artifact.reference())
                    }
                    [name_arg, artifact_arg] => {
                        let step_name = self
                            .resolve_string(name_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        let artifact = self
                            .resolve_artifact_ref(artifact_arg)
                            .ok_or_else(|| self.unsupported(method))?;
                        (step_name, artifact.reference())
                    }
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::InstallArtifact(
                        BuildEvaluationInstallArtifactRequest {
                            name: step_name.clone(),
                            artifact,
                            depends_on: Vec::new(),
                        },
                    ),
                });
                Ok(Some(ExecValue::Install { name: step_name }))
            }

            "install_file" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| self.unsupported(method))?;
                let source_field = fields
                    .iter()
                    .find(|field| field.name == "path" || field.name == "source")
                    .ok_or_else(|| {
                        BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "install_file config is invalid: missing 'source'".to_string(),
                        )
                    })?;
                let resolved = self.resolve_path_handle(&source_field.value).ok_or_else(|| {
                    BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "install_file config is invalid: 'source' must be a source-file handle or generated-output handle".to_string(),
                    )
                })?;
                let kind = match resolved.descriptor.class {
                    PathHandleClass::File => match resolved.generated_name {
                        Some(generated_name) => BuildEvaluationOperationKind::InstallGeneratedFile {
                            name: name.clone(),
                            generated_name,
                        },
                        None => BuildEvaluationOperationKind::InstallFile(InstallFileRequest {
                            name: name.clone(),
                            path: resolved.descriptor.relative_path.clone(),
                            depends_on: Vec::new(),
                        }),
                    },
                    PathHandleClass::Dir => {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "install_file config is invalid: 'source' must be a source-file handle or generated-output handle, not a source-dir handle".to_string(),
                        ))
                    }
                };
                self.output
                    .operations
                    .push(BuildEvaluationOperation { origin, kind });
                Ok(Some(ExecValue::Install { name }))
            }

            "install_dir" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| self.unsupported(method))?;
                let source = fields
                    .iter()
                    .find(|field| field.name == "source")
                    .ok_or_else(|| self.unsupported(method))?;
                let resolved = self.resolve_path_handle(&source.value).ok_or_else(|| {
                    BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "install_dir config is invalid: 'source' must be a source-dir handle"
                            .to_string(),
                    )
                })?;
                let kind = match resolved.descriptor.class {
                    PathHandleClass::Dir => match resolved.generated_name {
                        Some(generated_name) => BuildEvaluationOperationKind::InstallGeneratedDir {
                            name: name.clone(),
                            generated_name,
                        },
                        None => BuildEvaluationOperationKind::InstallDir(InstallDirRequest {
                            name: name.clone(),
                            path: resolved.descriptor.relative_path.clone(),
                            depends_on: Vec::new(),
                        }),
                    },
                    PathHandleClass::File => {
                        let actual = match resolved.descriptor.provenance {
                            PathHandleProvenance::Source => "source-file handle",
                            PathHandleProvenance::Generated => "generated-output handle",
                            PathHandleProvenance::DependencyFile => "dependency-file handle",
                            PathHandleProvenance::DependencyDir => "dependency-dir handle",
                            PathHandleProvenance::DependencyGenerated => {
                                "dependency-generated-output handle"
                            }
                            PathHandleProvenance::DependencyPath => "dependency-path handle",
                            PathHandleProvenance::PkgConfigHeader => "pkg-config header handle",
                            PathHandleProvenance::PkgConfigLibrary => "pkg-config library handle",
                        };
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!(
                                "install_dir config is invalid: 'source' must be a source-dir handle, not a {actual}"
                            ),
                        ));
                    }
                };
                self.output
                    .operations
                    .push(BuildEvaluationOperation { origin, kind });
                Ok(Some(ExecValue::Install { name }))
            }

            "write_file" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| self.unsupported(method))?;
                let path = self
                    .resolve_field_string(fields, "path")
                    .ok_or_else(|| self.unsupported(method))?;
                let contents = self
                    .resolve_field_string(fields, "contents")
                    .ok_or_else(|| self.unsupported(method))?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::WriteFile(WriteFileRequest {
                        name: name.clone(),
                        path: path.clone(),
                        contents,
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    name.clone(),
                    path.clone(),
                    BuildRuntimeGeneratedFileKind::Write,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name,
                    path,
                    kind: BuildRuntimeGeneratedFileKind::Write,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "copy_file" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self.resolve_field_string(fields, "name").ok_or_else(|| {
                    self.invalid_config(method, "graph.copy_file requires string field 'name'")
                })?;
                let source_path = self.resolve_source_file_config(method, fields, "source")?;
                let destination_path = self
                    .resolve_field_string(fields, "path")
                    .or_else(|| self.resolve_field_string(fields, "destination"))
                    .or_else(|| self.resolve_field_string(fields, "destination_path"))
                    .ok_or_else(|| {
                        self.invalid_config(
                            method,
                            "graph.copy_file requires a destination field: 'path' \
                             (also accepted: 'destination', 'destination_path')",
                        )
                    })?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::CopyFile(CopyFileRequest {
                        name: name.clone(),
                        source_path,
                        destination_path: destination_path.clone(),
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    name.clone(),
                    destination_path.clone(),
                    BuildRuntimeGeneratedFileKind::Copy,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name,
                    path: destination_path,
                    kind: BuildRuntimeGeneratedFileKind::Copy,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "add_system_tool" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let tool = self
                    .resolve_field_string(fields, "tool")
                    .ok_or_else(|| self.unsupported(method))?;
                let args = self.resolve_field_string_list(fields, "args")?;
                let file_args = self.resolve_field_path_list(fields, "file_args")?;
                let env = self.resolve_field_string_map(fields, "env")?;
                let output = self
                    .resolve_field_string(fields, "output")
                    .or_else(|| self.resolve_field_string(fields, "path"))
                    .ok_or_else(|| self.unsupported(method))?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::SystemTool(SystemToolRequest {
                        tool: tool.clone(),
                        args,
                        file_args,
                        env,
                        outputs: vec![output.clone()],
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    tool.clone(),
                    output.clone(),
                    BuildRuntimeGeneratedFileKind::ToolOutput,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name: output.clone(),
                    path: output,
                    kind: BuildRuntimeGeneratedFileKind::ToolOutput,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "add_system_tool_dir" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let tool = self
                    .resolve_field_string(fields, "tool")
                    .ok_or_else(|| self.unsupported(method))?;
                let args = self.resolve_field_string_list(fields, "args")?;
                let file_args = self.resolve_field_path_list(fields, "file_args")?;
                let env = self.resolve_field_string_map(fields, "env")?;
                let output = self
                    .resolve_field_string(fields, "output_dir")
                    .ok_or_else(|| self.unsupported(method))?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::SystemToolDir(SystemToolRequest {
                        tool: tool.clone(),
                        args,
                        file_args,
                        env,
                        outputs: vec![output.clone()],
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    tool.clone(),
                    output.clone(),
                    BuildRuntimeGeneratedFileKind::GeneratedDir,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name: output.clone(),
                    path: output,
                    kind: BuildRuntimeGeneratedFileKind::GeneratedDir,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "add_system_lib" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self.resolve_field_string(fields, "name").ok_or_else(|| {
                    BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "add_system_lib config is invalid: missing 'name'".to_string(),
                    )
                })?;
                if let Err(error) = crate::api::validate_system_library_name(name.trim()) {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        match error {
                            crate::api::BuildApiNameError::Empty => {
                                "add_system_lib config is invalid: 'name' must not be empty"
                                    .to_string()
                            }
                            crate::api::BuildApiNameError::InvalidCharacter(ch) => format!(
                                "add_system_lib config is invalid: 'name' contains '{ch}'; a \
                                 system library name may hold letters, digits, and -_.+"
                            ),
                        },
                    ));
                }
                let mode = match self.resolve_field_string(fields, "mode") {
                    Some(mode) => match mode.as_str() {
                        "static" => NativeLinkMode::Static,
                        "dynamic" => NativeLinkMode::Dynamic,
                        other => {
                            return Err(BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                format!(
                                    "add_system_lib config is invalid: library mode must be 'static' or 'dynamic' (got '{other}')"
                                ),
                            ))
                        }
                    },
                    None => NativeLinkMode::Dynamic,
                };
                let framework = match fields.iter().find(|field| field.name == "framework") {
                    Some(field) => match &field.value {
                        AstNode::Literal(fol_parser::ast::Literal::Boolean(value)) => *value,
                        AstNode::Identifier { name, .. } => {
                            match self.scope.get(name.as_str()) {
                                Some(ExecValue::Bool(value)) => *value,
                                _ => return Err(BuildEvaluationError::new(
                                    BuildEvaluationErrorKind::InvalidInput,
                                    "add_system_lib config is invalid: 'framework' must be a bool"
                                        .to_string(),
                                )),
                            }
                        }
                        _ => {
                            return Err(BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                "add_system_lib config is invalid: 'framework' must be a bool"
                                    .to_string(),
                            ))
                        }
                    },
                    None => false,
                };
                if framework && mode == NativeLinkMode::Static {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "add_system_lib config is invalid: framework libraries must use dynamic mode"
                            .to_string(),
                    ));
                }
                let search_path = self.resolve_field_string(fields, "search_path");
                Ok(Some(ExecValue::SystemLibrary {
                    request: SystemLibraryRequest {
                        name,
                        mode,
                        framework,
                        search_path,
                    },
                }))
            }

            "add_codegen" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let kind_str = self
                    .resolve_field_string(fields, "kind")
                    .ok_or_else(|| self.unsupported(method))?;
                let input = self
                    .resolve_field_string(fields, "input")
                    .ok_or_else(|| self.unsupported(method))?;
                let output = self
                    .resolve_field_string(fields, "output")
                    .or_else(|| self.resolve_field_string(fields, "path"))
                    .ok_or_else(|| self.unsupported(method))?;
                let codegen_kind = match kind_str.as_str() {
                    "fol" | "fol-to-fol" => crate::CodegenKind::FolToFol,
                    "schema" => crate::CodegenKind::Schema,
                    "asset" | "asset-preprocess" => crate::CodegenKind::AssetPreprocess,
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::Codegen(CodegenRequest {
                        kind: codegen_kind,
                        input,
                        output: output.clone(),
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    output.clone(),
                    output.clone(),
                    BuildRuntimeGeneratedFileKind::CodegenOutput,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name: output.clone(),
                    path: output,
                    kind: BuildRuntimeGeneratedFileKind::CodegenOutput,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "add_codegen_dir" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let kind_str = self
                    .resolve_field_string(fields, "kind")
                    .ok_or_else(|| self.unsupported(method))?;
                let input = self
                    .resolve_field_string(fields, "input")
                    .ok_or_else(|| self.unsupported(method))?;
                let output = self
                    .resolve_field_string(fields, "output_dir")
                    .ok_or_else(|| self.unsupported(method))?;
                let codegen_kind = match kind_str.as_str() {
                    "fol" | "fol-to-fol" => crate::CodegenKind::FolToFol,
                    "schema" => crate::CodegenKind::Schema,
                    "asset" | "asset-preprocess" => crate::CodegenKind::AssetPreprocess,
                    _ => return Err(self.unsupported(method)),
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::CodegenDir(CodegenRequest {
                        kind: codegen_kind,
                        input,
                        output: output.clone(),
                    }),
                });
                let gen = BuildRuntimeGeneratedFile::new(
                    output.clone(),
                    output.clone(),
                    BuildRuntimeGeneratedFileKind::GeneratedDir,
                );
                self.output.generated_files.push(gen);
                Ok(Some(ExecValue::GeneratedFile {
                    name: output.clone(),
                    path: output,
                    kind: BuildRuntimeGeneratedFileKind::GeneratedDir,
                    provenance: PathHandleProvenance::Generated,
                }))
            }

            "dependency" => {
                let (alias, package, forwarded_args, evaluation_mode) = if let [AstNode::RecordInit { fields, .. }] =
                    args
                {
                    let alias = self
                        .resolve_field_string(fields, "alias")
                        .ok_or_else(|| self.unsupported(method))?;
                    let package = self
                        .resolve_field_string(fields, "package")
                        .ok_or_else(|| self.unsupported(method))?;
                    let forwarded_args = self.resolve_dependency_args(fields)?.unwrap_or_default();
                    let mode = self
                        .resolve_field_string(fields, "mode")
                        .and_then(|v| crate::DependencyBuildEvaluationMode::parse(v.as_str()));
                    if mode.is_some_and(|mode| mode != crate::DependencyBuildEvaluationMode::Eager)
                    {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "graph.dependency config is invalid: direct graph dependencies currently support only mode = 'eager'".to_string(),
                        ));
                    }
                    (alias, package, forwarded_args, mode)
                } else if let [alias_arg, package_arg] = args {
                    let alias = self
                        .resolve_string(alias_arg)
                        .ok_or_else(|| self.unsupported(method))?;
                    let package = self
                        .resolve_string(package_arg)
                        .ok_or_else(|| self.unsupported(method))?;
                    (
                        alias,
                        package,
                        std::collections::BTreeMap::<String, crate::api::DependencyArgValue>::new(),
                        None,
                    )
                } else {
                    return Err(self.unsupported(method));
                };
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::Dependency(DependencyRequest {
                        alias: alias.clone(),
                        source_kind: crate::api::DependencySourceKind::PackageStore,
                        package,
                        args: forwarded_args,
                        evaluation_mode,
                        git_version: None,
                        git_hash: None,
                        follows: std::collections::BTreeMap::new(),
                        surface: None,
                    }),
                });
                Ok(Some(ExecValue::Dependency { alias }))
            }

            "add_module" => {
                let [AstNode::RecordInit { fields, .. }] = args else {
                    return Err(self.unsupported(method));
                };
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| self.unsupported(method))?;
                let root_module = self
                    .resolve_field_string(fields, "root")
                    .ok_or_else(|| self.unsupported(method))?;
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddModule(crate::api::AddModuleRequest {
                        name: name.clone(),
                        root_module,
                    }),
                });
                Ok(Some(ExecValue::Module { name }))
            }

            "file_from_root" => {
                let subpath = match args {
                    [arg] => self.resolve_string(arg).ok_or_else(|| {
                        BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "file_from_root requires one string path argument".to_string(),
                        )
                    })?,
                    _ => {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "file_from_root requires one string path argument".to_string(),
                        ))
                    }
                };
                if subpath.trim().is_empty() {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "file_from_root requires a non-empty relative path".to_string(),
                    ));
                }
                Ok(Some(ExecValue::SourceFile {
                    path: subpath,
                    provenance: PathHandleProvenance::Source,
                }))
            }

            "pkg_config" => {
                let package = match args {
                    [arg] => self.resolve_string(arg).ok_or_else(|| {
                        BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "pkg_config requires one string package name argument".to_string(),
                        )
                    })?,
                    _ => {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "pkg_config requires one string package name argument".to_string(),
                        ))
                    }
                };
                if package.trim().is_empty()
                    || package.starts_with('-')
                    || package == "."
                    || package == ".."
                    || package.contains('/')
                    || package.contains('\\')
                    || package.chars().any(char::is_whitespace)
                {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!("pkg_config requires a valid package name, got '{package}'"),
                    ));
                }
                Ok(Some(ExecValue::PkgConfig { package }))
            }

            "dir_from_root" => {
                let subpath = match args {
                    [arg] => self.resolve_string(arg).ok_or_else(|| {
                        BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "dir_from_root requires one string path argument".to_string(),
                        )
                    })?,
                    _ => {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            "dir_from_root requires one string path argument".to_string(),
                        ))
                    }
                };
                if subpath.trim().is_empty() {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        "dir_from_root requires a non-empty relative path".to_string(),
                    ));
                }
                Ok(Some(ExecValue::SourceDir {
                    path: subpath,
                    provenance: PathHandleProvenance::Source,
                }))
            }

            "build_root" => Ok(Some(ExecValue::Str(self.package_root_str.clone()))),

            "install_prefix" => Ok(Some(ExecValue::Str(self.install_prefix_str.clone()))),

            _ => Err(self.unsupported(method)),
        }
    }

    /// Reject a config field the method's canonical shape does not declare.
    ///
    /// Without this an unknown field is read by nobody and reported by nobody,
    /// so a typo silently takes the default and a frozen spelling cannot be
    /// enforced.
    pub(super) fn reject_unknown_config_fields(
        &self,
        method: &str,
        fields: &[fol_parser::ast::RecordInitField],
    ) -> Result<(), BuildEvaluationError> {
        let Some(known) = crate::semantic::config_shape_field_names(method) else {
            return Ok(());
        };
        for field in fields {
            if !known.iter().any(|name| name == &field.name) {
                return Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!(
                        "{method} config is invalid: unknown field '{}'; {method} accepts {}",
                        field.name,
                        known.join(", ")
                    ),
                ));
            }
        }
        Ok(())
    }

    /// `run-<name>` or `install-<name>`, with the kind added where another
    /// artifact of that name already has the step.
    fn artifact_step_name(&self, action: &str, artifact: &ExecArtifact) -> String {
        let name = format!("{action}-{}", artifact.name);
        let taken = self.output.operations.iter().any(|operation| {
            let (step, other) = match &operation.kind {
                BuildEvaluationOperationKind::AddRun(run) => (&run.name, &run.artifact),
                BuildEvaluationOperationKind::InstallArtifact(install) => {
                    (&install.name, &install.artifact)
                }
                _ => return false,
            };
            *step == name && *other != artifact.reference()
        });
        match artifact.kind.filter(|_| taken) {
            Some(kind) => format!("{name}-{}", kind.label().replace(' ', "-")),
            None => name,
        }
    }

    pub(super) fn eval_artifact_method(
        &mut self,
        method: &str,
        args: &[AstNode],
        origin: Option<fol_parser::ast::SyntaxOrigin>,
    ) -> Result<Option<ExecValue>, BuildEvaluationError> {
        let (name, root_module, fol_model, target, optimize, board) = match args {
            [AstNode::RecordInit { fields, .. }] => {
                self.reject_unknown_config_fields(method, fields)?;
                let name = self
                    .resolve_field_string(fields, "name")
                    .ok_or_else(|| BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!("{method} config is invalid: artifact config requires string field 'name'"),
                    ))?;
                let root_field = fields
                    .iter()
                    .find(|f| f.name == "root" || f.name == "root_module")
                    .ok_or_else(|| {
                        BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!("{method} config is invalid: artifact config requires 'root'"),
                        )
                    })?;
                let root_module = self
                    .eval_artifact_config_value(&root_field.value, &["path", "string"])?
                    .ok_or_else(|| BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!("{method} config is invalid: artifact 'root' must be a string path or path-like option"),
                    ))?;
                if root_module.placeholder_string().trim().is_empty() {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!("{method} config is invalid: artifact 'root' must not be empty"),
                    ));
                }
                let target = fields
                    .iter()
                    .find(|f| f.name == "target")
                    .map(|f| {
                        self.eval_artifact_config_value(&f.value, &["target", "string"])?
                            .ok_or_else(|| BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                format!("{method} config is invalid: artifact 'target' must be a target handle or string triple"),
                            ))
                    })
                    .transpose()?;
                let fol_model = match fields.iter().find(|f| f.name == "fol_model") {
                    Some(field) => {
                        let raw = self
                            .resolve_string(&field.value)
                            .ok_or_else(|| BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                format!("{method} config is invalid: artifact 'fol_model' must be a string"),
                            ))?;
                        match raw.as_str() {
                            "core" => BuildArtifactFolModel::Core,
                            "memo" => BuildArtifactFolModel::Memo,
                            _ => {
                                return Err(BuildEvaluationError::new(
                                    BuildEvaluationErrorKind::InvalidInput,
                                    format!(
                                        "artifact fol_model must be one of: core, memo (got '{}')",
                                        raw
                                    ),
                                ))
                            }
                        }
                    }
                    None => BuildArtifactFolModel::Memo,
                };
                let optimize = fields
                    .iter()
                    .find(|f| f.name == "optimize")
                    .map(|f| {
                        self.eval_artifact_config_value(&f.value, &["optimize", "string"])?
                            .ok_or_else(|| BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                format!("{method} config is invalid: artifact 'optimize' must be an optimize handle or string mode"),
                            ))
                    })
                    .transpose()?;
                let board = fields
                    .iter()
                    .find(|f| f.name == "board")
                    .map(|field| {
                        let raw = self.resolve_string(&field.value).ok_or_else(|| {
                            BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                "artifact 'board' must be a string",
                            )
                        })?;
                        fol_types::TargetBoard::parse(&raw).ok_or_else(|| {
                            BuildEvaluationError::new(
                                BuildEvaluationErrorKind::InvalidInput,
                                format!("unsupported artifact board '{raw}'"),
                            )
                        })
                    })
                    .transpose()?;
                (name, root_module, fol_model, target, optimize, board)
            }
            [name_arg, root_arg] => {
                let name = self
                    .resolve_string(name_arg)
                    .ok_or_else(|| self.unsupported(method))?;
                let root_module = self
                    .eval_artifact_config_value(root_arg, &["path", "string"])?
                    .ok_or_else(|| self.unsupported(method))?;
                (
                    name,
                    root_module,
                    BuildArtifactFolModel::Memo,
                    None,
                    None,
                    None,
                )
            }
            _ => return Err(self.unsupported(method)),
        };

        let kind = match method {
            "add_static_lib" => BuildArtifactKind::StaticLibrary,
            "add_shared_lib" => BuildArtifactKind::SharedLibrary,
            "add_test" => BuildArtifactKind::Test,
            _ => BuildArtifactKind::Executable,
        };
        let artifact = ExecArtifact {
            kind: Some(kind),
            name: name.clone(),
            root_module: root_module.clone(),
            fol_model,
            target: target.clone(),
            optimize: optimize.clone(),
        };
        match method {
            "add_exe" => {
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddExe(ExecutableRequest {
                        name: name.clone(),
                        root_module: root_module.clone(),
                        fol_model,
                        target: target.clone(),
                        optimize: optimize.clone(),
                        board,
                    }),
                });
            }
            "add_static_lib" => {
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddStaticLib(StaticLibraryRequest {
                        name: name.clone(),
                        root_module: root_module.clone(),
                        fol_model,
                        target: target.clone(),
                        optimize: optimize.clone(),
                    }),
                });
            }
            "add_shared_lib" => {
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddSharedLib(SharedLibraryRequest {
                        name: name.clone(),
                        root_module: root_module.clone(),
                        fol_model,
                        target: target.clone(),
                        optimize: optimize.clone(),
                    }),
                });
            }
            "add_test" => {
                self.output.operations.push(BuildEvaluationOperation {
                    origin,
                    kind: BuildEvaluationOperationKind::AddTest(TestArtifactRequest {
                        name: name.clone(),
                        root_module: root_module.clone(),
                        fol_model,
                        target: target.clone(),
                        optimize: optimize.clone(),
                    }),
                });
            }
            _ => {
                return Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::Internal,
                    format!("eval_artifact_method called with unexpected method '{method}'"),
                ));
            }
        }

        Ok(Some(ExecValue::Artifact(artifact)))
    }
}
