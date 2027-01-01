#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildStdlibModuleKind {
    Root,
    Types,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStdlibModulePath {
    pub package: String,
    pub module: String,
    pub kind: BuildStdlibModuleKind,
}

impl BuildStdlibModulePath {
    pub fn root() -> Self {
        Self {
            package: "fol/build".to_string(),
            module: "build".to_string(),
            kind: BuildStdlibModuleKind::Root,
        }
    }

    pub fn types() -> Self {
        Self {
            package: "fol/build".to_string(),
            module: "build/types".to_string(),
            kind: BuildStdlibModuleKind::Types,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildStdlibImportSurface {
    pub canonical_import_alias: String,
    pub root_module: BuildStdlibModulePath,
}

impl BuildStdlibImportSurface {
    pub fn canonical() -> Self {
        Self {
            canonical_import_alias: "build".to_string(),
            root_module: BuildStdlibModulePath::root(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSemanticTypeFamily {
    BuildContext,
    Graph,
    ArtifactHandle,
    SystemLibraryHandle,
    PkgConfigHandle,
    ModuleHandle,
    StepHandle,
    RunHandle,
    InstallHandle,
    DependencyHandle,
    DependencyModuleHandle,
    DependencyArtifactHandle,
    DependencyStepHandle,
    DependencyGeneratedOutputHandle,
    GeneratedFileHandle,
    SourceFileHandle,
    SourceDirHandle,
    TargetOptionHandle,
    OptimizeOptionHandle,
    OptionHandle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticType {
    pub module: BuildStdlibModulePath,
    pub name: String,
    pub family: BuildSemanticTypeFamily,
}

impl BuildSemanticType {
    pub fn build_context() -> Self {
        Self {
            module: BuildStdlibModulePath::root(),
            name: "BuildContext".to_string(),
            family: BuildSemanticTypeFamily::BuildContext,
        }
    }

    pub fn graph() -> Self {
        Self {
            module: BuildStdlibModulePath::root(),
            name: "Graph".to_string(),
            family: BuildSemanticTypeFamily::Graph,
        }
    }

    pub fn artifact_handle() -> Self {
        Self::types_named("Artifact", BuildSemanticTypeFamily::ArtifactHandle)
    }

    pub fn step_handle() -> Self {
        Self::types_named("Step", BuildSemanticTypeFamily::StepHandle)
    }

    pub fn run_handle() -> Self {
        Self::types_named("Run", BuildSemanticTypeFamily::RunHandle)
    }

    pub fn install_handle() -> Self {
        Self::types_named("Install", BuildSemanticTypeFamily::InstallHandle)
    }

    pub fn dependency_handle() -> Self {
        Self::types_named("Dependency", BuildSemanticTypeFamily::DependencyHandle)
    }

    pub fn dependency_module_handle() -> Self {
        Self::types_named(
            "DependencyModule",
            BuildSemanticTypeFamily::DependencyModuleHandle,
        )
    }

    pub fn dependency_artifact_handle() -> Self {
        Self::types_named(
            "DependencyArtifact",
            BuildSemanticTypeFamily::DependencyArtifactHandle,
        )
    }

    pub fn dependency_step_handle() -> Self {
        Self::types_named(
            "DependencyStep",
            BuildSemanticTypeFamily::DependencyStepHandle,
        )
    }

    pub fn dependency_generated_output_handle() -> Self {
        Self::types_named(
            "DependencyGeneratedOutput",
            BuildSemanticTypeFamily::DependencyGeneratedOutputHandle,
        )
    }

    pub fn generated_file_handle() -> Self {
        Self::types_named(
            "GeneratedFile",
            BuildSemanticTypeFamily::GeneratedFileHandle,
        )
    }

    pub fn source_file_handle() -> Self {
        Self::types_named("SourceFile", BuildSemanticTypeFamily::SourceFileHandle)
    }

    pub fn source_dir_handle() -> Self {
        Self::types_named("SourceDir", BuildSemanticTypeFamily::SourceDirHandle)
    }

    pub fn module_handle() -> Self {
        Self::types_named("Module", BuildSemanticTypeFamily::ModuleHandle)
    }

    pub fn target_option_handle() -> Self {
        Self::types_named("TargetOption", BuildSemanticTypeFamily::TargetOptionHandle)
    }

    pub fn optimize_option_handle() -> Self {
        Self::types_named(
            "OptimizeOption",
            BuildSemanticTypeFamily::OptimizeOptionHandle,
        )
    }

    pub fn option_handle() -> Self {
        Self::types_named("Option", BuildSemanticTypeFamily::OptionHandle)
    }

    fn types_named(name: &str, family: BuildSemanticTypeFamily) -> Self {
        Self {
            module: BuildStdlibModulePath::types(),
            name: name.to_string(),
            family,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSemanticParameterShape {
    Scalar,
    Record,
    Handle,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticMethodParameter {
    pub name: String,
    pub shape: BuildSemanticParameterShape,
    pub value_type: Option<BuildSemanticTypeFamily>,
    pub optional: bool,
    pub variadic: bool,
}

impl BuildSemanticMethodParameter {
    pub fn scalar(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            shape: BuildSemanticParameterShape::Scalar,
            value_type: None,
            optional: false,
            variadic: false,
        }
    }

    pub fn record(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            shape: BuildSemanticParameterShape::Record,
            value_type: None,
            optional: false,
            variadic: false,
        }
    }

    pub fn handle(name: impl Into<String>, family: BuildSemanticTypeFamily) -> Self {
        Self {
            name: name.into(),
            shape: BuildSemanticParameterShape::Handle,
            value_type: Some(family),
            optional: false,
            variadic: false,
        }
    }

    pub fn optional(mut self) -> Self {
        self.optional = true;
        self
    }

    pub fn variadic(mut self) -> Self {
        self.variadic = true;
        self
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticMethodSignature {
    pub receiver: BuildSemanticTypeFamily,
    pub name: String,
    pub params: Vec<BuildSemanticMethodParameter>,
    pub returns: Option<BuildSemanticTypeFamily>,
    pub chainable: bool,
}

impl BuildSemanticMethodSignature {
    pub fn new(receiver: BuildSemanticTypeFamily, name: impl Into<String>) -> Self {
        Self {
            receiver,
            name: name.into(),
            params: Vec::new(),
            returns: None,
            chainable: false,
        }
    }

    pub fn with_param(mut self, param: BuildSemanticMethodParameter) -> Self {
        self.params.push(param);
        self
    }

    pub fn returning(mut self, family: BuildSemanticTypeFamily) -> Self {
        self.returns = Some(family);
        self
    }

    pub fn chainable(mut self) -> Self {
        self.chainable = true;
        self
    }
}

pub fn canonical_graph_method_signatures() -> Vec<BuildSemanticMethodSignature> {
    vec![
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "standard_target")
            .with_param(BuildSemanticMethodParameter::record("config").optional())
            .returning(BuildSemanticTypeFamily::TargetOptionHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "standard_optimize")
            .with_param(BuildSemanticMethodParameter::record("config").optional())
            .returning(BuildSemanticTypeFamily::OptimizeOptionHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "option")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::OptionHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_exe")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ArtifactHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_static_lib")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ArtifactHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_shared_lib")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ArtifactHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_test")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ArtifactHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "step")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .with_param(BuildSemanticMethodParameter::scalar("description").optional())
            .with_param(
                BuildSemanticMethodParameter::handle(
                    "depends_on",
                    BuildSemanticTypeFamily::StepHandle,
                )
                .variadic(),
            )
            .returning(BuildSemanticTypeFamily::StepHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_run")
            .with_param(BuildSemanticMethodParameter::handle(
                "artifact",
                BuildSemanticTypeFamily::ArtifactHandle,
            ))
            .returning(BuildSemanticTypeFamily::RunHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "install")
            .with_param(BuildSemanticMethodParameter::handle(
                "artifact",
                BuildSemanticTypeFamily::ArtifactHandle,
            ))
            .returning(BuildSemanticTypeFamily::InstallHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "install_file")
            .with_param(BuildSemanticMethodParameter::scalar("path"))
            .returning(BuildSemanticTypeFamily::InstallHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "install_dir")
            .with_param(BuildSemanticMethodParameter::scalar("path"))
            .returning(BuildSemanticTypeFamily::InstallHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "write_file")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "copy_file")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_system_tool")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_system_tool_dir")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_system_lib")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::SystemLibraryHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_codegen")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_codegen_dir")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "dependency")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::DependencyHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "dependency")
            .with_param(BuildSemanticMethodParameter::scalar("alias"))
            .with_param(BuildSemanticMethodParameter::scalar("package"))
            .returning(BuildSemanticTypeFamily::DependencyHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_module")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ModuleHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "file_from_root")
            .with_param(BuildSemanticMethodParameter::scalar("subpath"))
            .returning(BuildSemanticTypeFamily::SourceFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "pkg_config")
            .with_param(BuildSemanticMethodParameter::scalar("package"))
            .returning(BuildSemanticTypeFamily::PkgConfigHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "dir_from_root")
            .with_param(BuildSemanticMethodParameter::scalar("subpath"))
            .returning(BuildSemanticTypeFamily::SourceDirHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "build_root"),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "install_prefix"),
    ]
}

pub fn canonical_build_context_method_signatures() -> Vec<BuildSemanticMethodSignature> {
    vec![
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "meta")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "require_fol")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "add_dep")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::DependencyHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "override_dep")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_module")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_artifact")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_step")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_file")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_dir")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_path")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_output")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "export_c_import")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::BuildContext)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::BuildContext, "graph")
            .returning(BuildSemanticTypeFamily::Graph),
    ]
}

pub fn canonical_handle_method_signatures() -> Vec<BuildSemanticMethodSignature> {
    vec![
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::StepHandle, "depend_on")
            .with_param(BuildSemanticMethodParameter::handle(
                "step",
                BuildSemanticTypeFamily::StepHandle,
            ))
            .returning(BuildSemanticTypeFamily::StepHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "depend_on")
            .with_param(BuildSemanticMethodParameter::handle(
                "step",
                BuildSemanticTypeFamily::StepHandle,
            ))
            .returning(BuildSemanticTypeFamily::RunHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::InstallHandle, "depend_on")
            .with_param(BuildSemanticMethodParameter::handle(
                "step",
                BuildSemanticTypeFamily::StepHandle,
            ))
            .returning(BuildSemanticTypeFamily::InstallHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "module")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::DependencyModuleHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "artifact")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::DependencyArtifactHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "step")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::DependencyStepHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "file")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::SourceFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "dir")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::SourceDirHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "path")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::DependencyHandle, "generated")
            .with_param(BuildSemanticMethodParameter::scalar("name"))
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        // Artifact handle methods
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "link")
            .with_param(BuildSemanticMethodParameter::handle(
                "dep_artifact",
                BuildSemanticTypeFamily::ArtifactHandle,
            )),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "link")
            .with_param(BuildSemanticMethodParameter::handle(
                "system_lib",
                BuildSemanticTypeFamily::SystemLibraryHandle,
            )),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "import")
            .with_param(BuildSemanticMethodParameter::handle(
                "dep_module",
                BuildSemanticTypeFamily::ModuleHandle,
            )),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "add_asm")
            .with_param(BuildSemanticMethodParameter::scalar("path")),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "add_generated")
            .with_param(BuildSemanticMethodParameter::handle(
                "gen_file",
                BuildSemanticTypeFamily::GeneratedFileHandle,
            )),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "add_c_import")
            .with_param(BuildSemanticMethodParameter::record("config")),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "use_c_import")
            .with_param(BuildSemanticMethodParameter::record("config")),
        BuildSemanticMethodSignature::new(
            BuildSemanticTypeFamily::ArtifactHandle,
            "set_abi_version",
        )
        .with_param(BuildSemanticMethodParameter::record("config"))
        .returning(BuildSemanticTypeFamily::ArtifactHandle)
        .chainable(),
        BuildSemanticMethodSignature::new(
            BuildSemanticTypeFamily::ArtifactHandle,
            "add_abi_export",
        )
        .with_param(BuildSemanticMethodParameter::record("config"))
        .returning(BuildSemanticTypeFamily::ArtifactHandle)
        .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::ArtifactHandle, "add_abi_const")
            .with_param(BuildSemanticMethodParameter::record("config"))
            .returning(BuildSemanticTypeFamily::ArtifactHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(
            BuildSemanticTypeFamily::ArtifactHandle,
            "add_abi_handles",
        )
        .with_param(BuildSemanticMethodParameter::record("config"))
        .returning(BuildSemanticTypeFamily::ArtifactHandle)
        .chainable(),
        BuildSemanticMethodSignature::new(
            BuildSemanticTypeFamily::ArtifactHandle,
            "export_abi_module",
        )
        .with_param(BuildSemanticMethodParameter::record("config"))
        .returning(BuildSemanticTypeFamily::ArtifactHandle)
        .chainable(),
        // Run handle methods
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "add_arg")
            .with_param(BuildSemanticMethodParameter::scalar("value"))
            .returning(BuildSemanticTypeFamily::RunHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "add_file_arg")
            .with_param(BuildSemanticMethodParameter::handle(
                "gen_file",
                BuildSemanticTypeFamily::GeneratedFileHandle,
            ))
            .returning(BuildSemanticTypeFamily::RunHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "add_dir_arg")
            .with_param(BuildSemanticMethodParameter::scalar("path"))
            .returning(BuildSemanticTypeFamily::RunHandle)
            .chainable(),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "capture_stdout")
            .returning(BuildSemanticTypeFamily::GeneratedFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::RunHandle, "set_env")
            .with_param(BuildSemanticMethodParameter::scalar("key"))
            .with_param(BuildSemanticMethodParameter::scalar("value"))
            .returning(BuildSemanticTypeFamily::RunHandle)
            .chainable(),
        // Step handle methods
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::StepHandle, "attach")
            .with_param(BuildSemanticMethodParameter::handle(
                "gen_file",
                BuildSemanticTypeFamily::GeneratedFileHandle,
            ))
            .returning(BuildSemanticTypeFamily::StepHandle)
            .chainable(),
        // PkgConfig handle methods
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::PkgConfigHandle, "header")
            .with_param(BuildSemanticMethodParameter::scalar("subpath"))
            .returning(BuildSemanticTypeFamily::SourceFileHandle),
        BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::PkgConfigHandle, "library")
            .with_param(BuildSemanticMethodParameter::scalar("name").optional())
            .returning(BuildSemanticTypeFamily::SourceFileHandle),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSemanticRecordShapeKind {
    BuildContextConfig,
    ArtifactConfig,
    OptionConfig,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticRecordField {
    pub name: String,
    pub required: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticRecordShape {
    pub name: String,
    pub kind: BuildSemanticRecordShapeKind,
    pub fields: Vec<BuildSemanticRecordField>,
}

impl BuildSemanticRecordShape {
    pub fn build_context(
        name: impl Into<String>,
        fields: impl IntoIterator<Item = BuildSemanticRecordField>,
    ) -> Self {
        Self {
            name: name.into(),
            kind: BuildSemanticRecordShapeKind::BuildContextConfig,
            fields: fields.into_iter().collect(),
        }
    }

    pub fn artifact(
        name: impl Into<String>,
        fields: impl IntoIterator<Item = BuildSemanticRecordField>,
    ) -> Self {
        Self {
            name: name.into(),
            kind: BuildSemanticRecordShapeKind::ArtifactConfig,
            fields: fields.into_iter().collect(),
        }
    }

    pub fn option(
        name: impl Into<String>,
        fields: impl IntoIterator<Item = BuildSemanticRecordField>,
    ) -> Self {
        Self {
            name: name.into(),
            kind: BuildSemanticRecordShapeKind::OptionConfig,
            fields: fields.into_iter().collect(),
        }
    }
}

impl BuildSemanticRecordField {
    pub fn required(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: true,
        }
    }

    pub fn optional(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            required: false,
        }
    }
}

pub fn canonical_artifact_config_shapes() -> Vec<BuildSemanticRecordShape> {
    let base_fields = vec![
        BuildSemanticRecordField::required("name"),
        BuildSemanticRecordField::required("root"),
        BuildSemanticRecordField::optional("fol_model"),
        BuildSemanticRecordField::optional("target"),
        BuildSemanticRecordField::optional("optimize"),
    ];
    let mut exe_fields = base_fields.clone();
    exe_fields.push(BuildSemanticRecordField::optional("board"));

    vec![
        BuildSemanticRecordShape::artifact("ExeConfig", exe_fields),
        BuildSemanticRecordShape::artifact("StaticLibConfig", base_fields.clone()),
        BuildSemanticRecordShape::artifact("SharedLibConfig", base_fields.clone()),
        BuildSemanticRecordShape::artifact("TestConfig", base_fields),
        BuildSemanticRecordShape::artifact(
            "AbiVersionConfig",
            [
                BuildSemanticRecordField::required("major"),
                BuildSemanticRecordField::required("minor"),
            ],
        ),
        BuildSemanticRecordShape::artifact(
            "AbiExportConfig",
            [
                BuildSemanticRecordField::required("routine"),
                BuildSemanticRecordField::required("symbol"),
                BuildSemanticRecordField::optional("handle"),
                BuildSemanticRecordField::optional("handle_role"),
                BuildSemanticRecordField::optional("destroy"),
                BuildSemanticRecordField::optional("style"),
                BuildSemanticRecordField::optional("buffer_mode"),
                BuildSemanticRecordField::optional("c_string"),
            ],
        ),
        BuildSemanticRecordShape::artifact(
            "AbiConstConfig",
            [
                BuildSemanticRecordField::required("constant"),
                BuildSemanticRecordField::required("symbol"),
            ],
        ),
        BuildSemanticRecordShape::artifact(
            "AbiModuleConfig",
            [
                BuildSemanticRecordField::required("prefix"),
                BuildSemanticRecordField::optional("module"),
                BuildSemanticRecordField::optional("exclude"),
                BuildSemanticRecordField::optional("style"),
            ],
        ),
        // Section 4.15 freezes this record. Adding a field here means adding
        // it to that table and to the `v4_contract_c_import_fields` fixture in
        // the same change.
        BuildSemanticRecordShape::artifact(
            "CImportConfig",
            [
                BuildSemanticRecordField::required("alias"),
                BuildSemanticRecordField::required("header"),
                BuildSemanticRecordField::optional("extra_headers"),
                BuildSemanticRecordField::required("provider"),
                BuildSemanticRecordField::required("provider_kind"),
                BuildSemanticRecordField::optional("default_error"),
                BuildSemanticRecordField::optional("handles"),
                BuildSemanticRecordField::optional("buffers"),
                BuildSemanticRecordField::optional("routines"),
                BuildSemanticRecordField::optional("target"),
                BuildSemanticRecordField::optional("dialect"),
                BuildSemanticRecordField::optional("compiler"),
                BuildSemanticRecordField::optional("sysroot"),
                BuildSemanticRecordField::optional("include_roots"),
                BuildSemanticRecordField::optional("system_include_roots"),
                BuildSemanticRecordField::optional("library_paths"),
                BuildSemanticRecordField::optional("provider_dependencies"),
                BuildSemanticRecordField::optional("defines"),
                BuildSemanticRecordField::optional("system_headers"),
            ],
        ),
    ]
}

pub fn canonical_build_context_config_shapes() -> Vec<BuildSemanticRecordShape> {
    vec![
        BuildSemanticRecordShape::build_context(
            "BuildMetaConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("version"),
                BuildSemanticRecordField::optional("kind"),
                BuildSemanticRecordField::optional("description"),
                BuildSemanticRecordField::optional("license"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildRequireFolConfig",
            [
                BuildSemanticRecordField::optional("minimum"),
                BuildSemanticRecordField::optional("exact"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildDependencyConfig",
            [
                BuildSemanticRecordField::required("alias"),
                BuildSemanticRecordField::required("source"),
                BuildSemanticRecordField::required("target"),
                BuildSemanticRecordField::optional("version"),
                BuildSemanticRecordField::optional("hash"),
                BuildSemanticRecordField::optional("mode"),
                BuildSemanticRecordField::optional("args"),
                BuildSemanticRecordField::optional("follows"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildOverrideDepConfig",
            [
                BuildSemanticRecordField::required("match_target"),
                BuildSemanticRecordField::required("source"),
                BuildSemanticRecordField::required("target"),
                BuildSemanticRecordField::optional("version"),
                BuildSemanticRecordField::optional("hash"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportModuleConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("module"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportArtifactConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("artifact"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportStepConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("step"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportFileConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("file"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportDirConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("dir"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportPathConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("path"),
            ],
        ),
        BuildSemanticRecordShape::build_context(
            "BuildExportOutputConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("output"),
            ],
        ),
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSemanticOptionValueKind {
    Target,
    Optimize,
    Bool,
    Int,
    String,
    Enum,
    Path,
}

pub fn canonical_option_config_shapes() -> Vec<BuildSemanticRecordShape> {
    vec![
        BuildSemanticRecordShape::option(
            "StandardTargetConfig",
            [
                BuildSemanticRecordField::optional("name"),
                BuildSemanticRecordField::optional("default"),
            ],
        ),
        BuildSemanticRecordShape::option(
            "StandardOptimizeConfig",
            [
                BuildSemanticRecordField::optional("name"),
                BuildSemanticRecordField::optional("default"),
            ],
        ),
        BuildSemanticRecordShape::option(
            "UserOptionConfig",
            [
                BuildSemanticRecordField::required("name"),
                BuildSemanticRecordField::required("kind"),
                BuildSemanticRecordField::optional("default"),
            ],
        ),
    ]
}

pub fn canonical_option_value_kinds() -> Vec<BuildSemanticOptionValueKind> {
    vec![
        BuildSemanticOptionValueKind::Target,
        BuildSemanticOptionValueKind::Optimize,
        BuildSemanticOptionValueKind::Bool,
        BuildSemanticOptionValueKind::Int,
        BuildSemanticOptionValueKind::String,
        BuildSemanticOptionValueKind::Enum,
        BuildSemanticOptionValueKind::Path,
    ]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildSemanticChainKind {
    StepDependency,
    RunDependency,
    InstallDependency,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuildSemanticChainMetadata {
    pub receiver: BuildSemanticTypeFamily,
    pub method: String,
    pub kind: BuildSemanticChainKind,
    pub carries_step_handle: bool,
}

pub fn canonical_chain_metadata() -> Vec<BuildSemanticChainMetadata> {
    vec![
        BuildSemanticChainMetadata {
            receiver: BuildSemanticTypeFamily::StepHandle,
            method: "depend_on".to_string(),
            kind: BuildSemanticChainKind::StepDependency,
            carries_step_handle: true,
        },
        BuildSemanticChainMetadata {
            receiver: BuildSemanticTypeFamily::RunHandle,
            method: "depend_on".to_string(),
            kind: BuildSemanticChainKind::RunDependency,
            carries_step_handle: true,
        },
        BuildSemanticChainMetadata {
            receiver: BuildSemanticTypeFamily::InstallHandle,
            method: "depend_on".to_string(),
            kind: BuildSemanticChainKind::InstallDependency,
            carries_step_handle: true,
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::{
        canonical_artifact_config_shapes, canonical_build_context_config_shapes,
        canonical_build_context_method_signatures, canonical_chain_metadata,
        canonical_graph_method_signatures, canonical_handle_method_signatures,
        canonical_option_config_shapes, canonical_option_value_kinds, BuildSemanticChainKind,
        BuildSemanticMethodParameter, BuildSemanticMethodSignature, BuildSemanticOptionValueKind,
        BuildSemanticParameterShape, BuildSemanticRecordShapeKind, BuildSemanticType,
        BuildSemanticTypeFamily, BuildStdlibImportSurface, BuildStdlibModuleKind,
        BuildStdlibModulePath,
    };

    #[test]
    fn build_stdlib_module_paths_keep_canonical_package_and_module_names() {
        let root = BuildStdlibModulePath::root();
        let types = BuildStdlibModulePath::types();

        assert_eq!(root.package, "fol/build");
        assert_eq!(root.module, "build");
        assert_eq!(root.kind, BuildStdlibModuleKind::Root);

        assert_eq!(types.package, "fol/build");
        assert_eq!(types.module, "build/types");
        assert_eq!(types.kind, BuildStdlibModuleKind::Types);
    }

    #[test]
    fn build_stdlib_import_surface_keeps_the_canonical_build_alias() {
        let surface = BuildStdlibImportSurface::canonical();

        assert_eq!(surface.canonical_import_alias, "build");
        assert_eq!(surface.root_module, BuildStdlibModulePath::root());
    }

    #[test]
    fn semantic_build_surface_types_keep_canonical_modules() {
        let build = BuildSemanticType::build_context();
        let graph = BuildSemanticType::graph();
        let artifact = BuildSemanticType::artifact_handle();
        let step = BuildSemanticType::step_handle();

        assert_eq!(build.module, BuildStdlibModulePath::root());
        assert_eq!(build.family, BuildSemanticTypeFamily::BuildContext);
        assert_eq!(graph.module, BuildStdlibModulePath::root());
        assert_eq!(graph.family, BuildSemanticTypeFamily::Graph);
        assert_eq!(artifact.module, BuildStdlibModulePath::types());
        assert_eq!(artifact.family, BuildSemanticTypeFamily::ArtifactHandle);
        assert_eq!(step.module, BuildStdlibModulePath::types());
        assert_eq!(step.family, BuildSemanticTypeFamily::StepHandle);
    }

    #[test]
    fn semantic_build_surface_handle_names_stay_stable() {
        assert_eq!(BuildSemanticType::build_context().name, "BuildContext");
        assert_eq!(BuildSemanticType::run_handle().name, "Run");
        assert_eq!(BuildSemanticType::install_handle().name, "Install");
        assert_eq!(BuildSemanticType::dependency_handle().name, "Dependency");
        assert_eq!(
            BuildSemanticType::dependency_module_handle().name,
            "DependencyModule"
        );
        assert_eq!(
            BuildSemanticType::dependency_artifact_handle().name,
            "DependencyArtifact"
        );
        assert_eq!(
            BuildSemanticType::dependency_step_handle().name,
            "DependencyStep"
        );
        assert_eq!(
            BuildSemanticType::dependency_generated_output_handle().name,
            "DependencyGeneratedOutput"
        );
        assert_eq!(
            BuildSemanticType::generated_file_handle().name,
            "GeneratedFile"
        );
        assert_eq!(BuildSemanticType::source_file_handle().name, "SourceFile");
        assert_eq!(BuildSemanticType::source_dir_handle().name, "SourceDir");
    }

    #[test]
    fn semantic_method_parameters_capture_scalar_record_and_handle_shapes() {
        let scalar = BuildSemanticMethodParameter::scalar("name");
        let record = BuildSemanticMethodParameter::record("config").optional();
        let handle = BuildSemanticMethodParameter::handle(
            "artifact",
            BuildSemanticTypeFamily::ArtifactHandle,
        )
        .variadic();

        assert_eq!(scalar.shape, BuildSemanticParameterShape::Scalar);
        assert_eq!(record.shape, BuildSemanticParameterShape::Record);
        assert!(record.optional);
        assert_eq!(handle.shape, BuildSemanticParameterShape::Handle);
        assert_eq!(
            handle.value_type,
            Some(BuildSemanticTypeFamily::ArtifactHandle)
        );
        assert!(handle.variadic);
    }

    #[test]
    fn semantic_method_signatures_keep_receiver_return_and_chainability() {
        let signature =
            BuildSemanticMethodSignature::new(BuildSemanticTypeFamily::Graph, "add_exe")
                .with_param(BuildSemanticMethodParameter::record("config"))
                .returning(BuildSemanticTypeFamily::ArtifactHandle)
                .chainable();

        assert_eq!(signature.receiver, BuildSemanticTypeFamily::Graph);
        assert_eq!(signature.name, "add_exe");
        assert_eq!(signature.params.len(), 1);
        assert_eq!(
            signature.returns,
            Some(BuildSemanticTypeFamily::ArtifactHandle)
        );
        assert!(signature.chainable);
    }

    #[test]
    fn canonical_graph_methods_cover_build_graph_entrypoints() {
        let signatures = canonical_graph_method_signatures();
        let names = signatures
            .iter()
            .map(|signature| signature.name.as_str())
            .collect::<Vec<_>>();

        assert!(names.contains(&"standard_target"));
        assert!(names.contains(&"standard_optimize"));
        assert!(names.contains(&"add_exe"));
        assert!(names.contains(&"step"));
        assert!(names.contains(&"write_file"));
        assert!(names.contains(&"copy_file"));
        assert!(names.contains(&"add_system_tool"));
        assert!(names.contains(&"add_system_tool_dir"));
        assert!(names.contains(&"add_system_lib"));
        assert!(names.contains(&"add_codegen"));
        assert!(names.contains(&"add_codegen_dir"));
        assert!(names.contains(&"dependency"));
        assert!(names.contains(&"file_from_root"));
        assert!(names.contains(&"dir_from_root"));
    }

    #[test]
    fn canonical_build_context_methods_cover_metadata_dependency_and_graph_access() {
        let signatures = canonical_build_context_method_signatures();
        let names = signatures
            .iter()
            .map(|signature| signature.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(signatures.len(), 13);
        assert!(names.contains(&"require_fol"));
        assert!(names.contains(&"meta"));
        assert!(names.contains(&"add_dep"));
        assert!(names.contains(&"override_dep"));
        assert!(names.contains(&"export_module"));
        assert!(names.contains(&"export_artifact"));
        assert!(names.contains(&"export_step"));
        assert!(names.contains(&"export_file"));
        assert!(names.contains(&"export_dir"));
        assert!(names.contains(&"export_path"));
        assert!(names.contains(&"export_output"));
        assert!(names.contains(&"export_c_import"));
        assert!(names.contains(&"graph"));
        assert_eq!(
            signatures
                .iter()
                .find(|signature| signature.name == "add_dep")
                .and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::DependencyHandle)
        );
        assert!(signatures
            .iter()
            .filter(|signature| signature.name.starts_with("export_") || signature.name == "meta")
            .all(|signature| signature.chainable));
    }

    #[test]
    fn canonical_build_context_graph_method_returns_graph_family() {
        let signatures = canonical_build_context_method_signatures();
        let graph = signatures
            .iter()
            .find(|signature| signature.name == "graph");

        assert_eq!(
            graph.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::Graph)
        );
    }

    #[test]
    fn canonical_build_context_config_shapes_cover_meta_and_dependency_records() {
        let shapes = canonical_build_context_config_shapes();
        let names = shapes
            .iter()
            .map(|shape| shape.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(shapes.len(), 11);
        assert!(names.contains(&"BuildRequireFolConfig"));
        assert!(names.contains(&"BuildMetaConfig"));
        assert!(names.contains(&"BuildDependencyConfig"));
        assert!(names.contains(&"BuildOverrideDepConfig"));
        assert!(names.contains(&"BuildExportModuleConfig"));
        assert!(names.contains(&"BuildExportArtifactConfig"));
        assert!(names.contains(&"BuildExportStepConfig"));
        assert!(names.contains(&"BuildExportFileConfig"));
        assert!(names.contains(&"BuildExportDirConfig"));
        assert!(names.contains(&"BuildExportPathConfig"));
        assert!(names.contains(&"BuildExportOutputConfig"));
        assert!(shapes
            .iter()
            .all(|shape| shape.kind == BuildSemanticRecordShapeKind::BuildContextConfig));
    }

    #[test]
    fn canonical_meta_config_requires_only_name_and_version() {
        let shapes = canonical_build_context_config_shapes();
        let meta = shapes
            .iter()
            .find(|shape| shape.name == "BuildMetaConfig")
            .expect("meta config should exist");

        let required = meta
            .fields
            .iter()
            .filter(|field| field.required)
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>();

        assert_eq!(required, vec!["name", "version"]);
        assert!(meta
            .fields
            .iter()
            .any(|field| field.name == "kind" && !field.required));
        assert!(meta
            .fields
            .iter()
            .any(|field| field.name == "description" && !field.required));
        assert!(meta
            .fields
            .iter()
            .any(|field| field.name == "license" && !field.required));
    }

    #[test]
    fn canonical_build_context_surface_keeps_receiver_param_and_shape_contracts() {
        let methods = canonical_build_context_method_signatures();
        let shapes = canonical_build_context_config_shapes();
        let meta = methods
            .iter()
            .find(|signature| signature.name == "meta")
            .unwrap();
        let add_dep = methods
            .iter()
            .find(|signature| signature.name == "add_dep")
            .unwrap();
        let export_module = methods
            .iter()
            .find(|signature| signature.name == "export_module")
            .unwrap();
        let graph = methods
            .iter()
            .find(|signature| signature.name == "graph")
            .unwrap();

        assert!(methods
            .iter()
            .all(|signature| signature.receiver == BuildSemanticTypeFamily::BuildContext));
        assert_eq!(meta.params.len(), 1);
        assert_eq!(meta.params[0].shape, BuildSemanticParameterShape::Record);
        assert_eq!(meta.returns, Some(BuildSemanticTypeFamily::BuildContext));
        assert_eq!(add_dep.params.len(), 1);
        assert_eq!(add_dep.params[0].shape, BuildSemanticParameterShape::Record);
        assert_eq!(export_module.params.len(), 1);
        assert_eq!(
            export_module.params[0].shape,
            BuildSemanticParameterShape::Record
        );
        assert!(graph.params.is_empty());
        assert_eq!(graph.returns, Some(BuildSemanticTypeFamily::Graph));
        assert!(shapes.iter().any(|shape| shape.name == "BuildMetaConfig"));
        assert!(shapes
            .iter()
            .any(|shape| shape.name == "BuildDependencyConfig"));
        assert!(shapes
            .iter()
            .any(|shape| shape.name == "BuildExportModuleConfig"));
        assert!(shapes
            .iter()
            .any(|shape| shape.name == "BuildExportFileConfig"));
    }

    #[test]
    fn canonical_graph_methods_return_expected_handle_families() {
        let signatures = canonical_graph_method_signatures();
        let add_exe = signatures
            .iter()
            .find(|signature| signature.name == "add_exe");
        let add_run = signatures
            .iter()
            .find(|signature| signature.name == "add_run");
        let install = signatures
            .iter()
            .find(|signature| signature.name == "install");
        let write_file = signatures
            .iter()
            .find(|signature| signature.name == "write_file");
        let add_codegen = signatures
            .iter()
            .find(|signature| signature.name == "add_codegen");
        let file_from_root = signatures
            .iter()
            .find(|signature| signature.name == "file_from_root");
        let dir_from_root = signatures
            .iter()
            .find(|signature| signature.name == "dir_from_root");

        assert_eq!(
            add_exe.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::ArtifactHandle)
        );
        assert_eq!(
            add_run.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::RunHandle)
        );
        assert_eq!(
            install.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::InstallHandle)
        );
        assert_eq!(
            write_file.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::GeneratedFileHandle)
        );
        assert_eq!(
            add_codegen.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::GeneratedFileHandle)
        );
        assert_eq!(
            file_from_root.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::SourceFileHandle)
        );
        assert_eq!(
            dir_from_root.and_then(|signature| signature.returns),
            Some(BuildSemanticTypeFamily::SourceDirHandle)
        );
    }

    #[test]
    fn canonical_handle_methods_cover_depend_on_chains() {
        let signatures = canonical_handle_method_signatures();
        let depend_on = signatures
            .iter()
            .filter(|signature| signature.name == "depend_on")
            .collect::<Vec<_>>();

        assert_eq!(depend_on.len(), 3);
        assert!(depend_on.iter().all(|signature| signature.chainable));
        assert!(signatures
            .iter()
            .any(|signature| signature.name == "module"));
        assert!(signatures
            .iter()
            .any(|signature| signature.name == "artifact"));
        assert!(signatures.iter().any(|signature| signature.name == "step"));
        assert!(signatures
            .iter()
            .any(|signature| signature.name == "generated"));
        let add_c_import = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::ArtifactHandle
                    && signature.name == "add_c_import"
            })
            .expect("artifact.add_c_import signature should exist");
        assert_eq!(add_c_import.params.len(), 1);
        assert_eq!(
            add_c_import.params[0].shape,
            BuildSemanticParameterShape::Record
        );
    }

    #[test]
    fn canonical_handle_methods_preserve_receiver_specific_returns() {
        let signatures = canonical_handle_method_signatures();
        let step = signatures
            .iter()
            .find(|signature| signature.receiver == BuildSemanticTypeFamily::StepHandle)
            .expect("step handle signature should exist");
        let run = signatures
            .iter()
            .find(|signature| signature.receiver == BuildSemanticTypeFamily::RunHandle)
            .expect("run handle signature should exist");
        let install = signatures
            .iter()
            .find(|signature| signature.receiver == BuildSemanticTypeFamily::InstallHandle)
            .expect("install handle signature should exist");
        let dependency_module = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::DependencyHandle
                    && signature.name == "module"
            })
            .expect("dependency module signature should exist");
        let dependency_generated = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::DependencyHandle
                    && signature.name == "generated"
            })
            .expect("dependency generated signature should exist");
        let dependency_file = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::DependencyHandle
                    && signature.name == "file"
            })
            .expect("dependency file signature should exist");
        let dependency_dir = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::DependencyHandle
                    && signature.name == "dir"
            })
            .expect("dependency dir signature should exist");
        let dependency_path = signatures
            .iter()
            .find(|signature| {
                signature.receiver == BuildSemanticTypeFamily::DependencyHandle
                    && signature.name == "path"
            })
            .expect("dependency path signature should exist");

        assert_eq!(step.returns, Some(BuildSemanticTypeFamily::StepHandle));
        assert_eq!(run.returns, Some(BuildSemanticTypeFamily::RunHandle));
        assert_eq!(
            install.returns,
            Some(BuildSemanticTypeFamily::InstallHandle)
        );
        assert_eq!(
            dependency_module.returns,
            Some(BuildSemanticTypeFamily::DependencyModuleHandle)
        );
        assert_eq!(
            dependency_generated.returns,
            Some(BuildSemanticTypeFamily::GeneratedFileHandle)
        );
        assert_eq!(
            dependency_file.returns,
            Some(BuildSemanticTypeFamily::SourceFileHandle)
        );
        assert_eq!(
            dependency_dir.returns,
            Some(BuildSemanticTypeFamily::SourceDirHandle)
        );
        assert_eq!(
            dependency_path.returns,
            Some(BuildSemanticTypeFamily::GeneratedFileHandle)
        );
    }

    #[test]
    fn canonical_artifact_config_shapes_cover_all_primary_artifact_kinds() {
        let shapes = canonical_artifact_config_shapes();
        let names = shapes
            .iter()
            .map(|shape| shape.name.as_str())
            .collect::<Vec<_>>();

        assert!(names.contains(&"ExeConfig"));
        assert!(names.contains(&"StaticLibConfig"));
        assert!(names.contains(&"SharedLibConfig"));
        assert!(names.contains(&"TestConfig"));
        assert!(names.contains(&"CImportConfig"));
        assert!(shapes
            .iter()
            .all(|shape| shape.kind == BuildSemanticRecordShapeKind::ArtifactConfig));
    }

    #[test]
    fn canonical_artifact_config_shapes_keep_required_name_and_root_fields() {
        let shapes = canonical_artifact_config_shapes();

        for shape in shapes
            .into_iter()
            // The attachment configs -- C import and the ABI records --
            // are not artifact constructors and share none of the base fields.
            .filter(|shape| {
                !matches!(
                    shape.name.as_str(),
                    "CImportConfig"
                        | "AbiVersionConfig"
                        | "AbiExportConfig"
                        | "AbiConstConfig"
                        | "AbiModuleConfig"
                )
            })
        {
            assert!(shape
                .fields
                .iter()
                .any(|field| field.name == "name" && field.required));
            assert!(shape
                .fields
                .iter()
                .any(|field| field.name == "root" && field.required));
        }
    }

    #[test]
    fn canonical_c_import_config_requires_typed_attachment_fields() {
        let shape = canonical_artifact_config_shapes()
            .into_iter()
            .find(|shape| shape.name == "CImportConfig")
            .expect("C import config shape should exist");
        let required = shape
            .fields
            .iter()
            .filter(|field| field.required)
            .map(|field| field.name.as_str())
            .collect::<Vec<_>>();

        // The alias joins the required set in M6: it names the FOL namespace
        // the import mounts under, and there is no defaulting rule that could
        // supply one without guessing.
        assert_eq!(
            required,
            vec!["alias", "header", "provider", "provider_kind"]
        );
    }

    #[test]
    fn canonical_artifact_config_shapes_allow_optional_fol_model_field() {
        let shapes = canonical_artifact_config_shapes();

        for shape in shapes
            .into_iter()
            // The attachment configs -- C import and the ABI records --
            // are not artifact constructors and share none of the base fields.
            .filter(|shape| {
                !matches!(
                    shape.name.as_str(),
                    "CImportConfig"
                        | "AbiVersionConfig"
                        | "AbiExportConfig"
                        | "AbiConstConfig"
                        | "AbiModuleConfig"
                )
            })
        {
            assert!(shape
                .fields
                .iter()
                .any(|field| field.name == "fol_model" && !field.required));
        }
    }

    #[test]
    fn canonical_option_config_shapes_cover_standard_and_user_option_forms() {
        let shapes = canonical_option_config_shapes();
        let names = shapes
            .iter()
            .map(|shape| shape.name.as_str())
            .collect::<Vec<_>>();

        assert!(names.contains(&"StandardTargetConfig"));
        assert!(names.contains(&"StandardOptimizeConfig"));
        assert!(names.contains(&"UserOptionConfig"));
        assert!(shapes
            .iter()
            .all(|shape| shape.kind == BuildSemanticRecordShapeKind::OptionConfig));
    }

    #[test]
    fn canonical_option_value_kinds_cover_all_current_build_option_families() {
        let kinds = canonical_option_value_kinds();

        assert!(kinds.contains(&BuildSemanticOptionValueKind::Target));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::Optimize));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::Bool));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::Int));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::String));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::Enum));
        assert!(kinds.contains(&BuildSemanticOptionValueKind::Path));
    }

    #[test]
    fn canonical_chain_metadata_covers_depend_on_receivers() {
        let metadata = canonical_chain_metadata();

        assert_eq!(metadata.len(), 3);
        assert!(metadata.iter().all(|entry| entry.method == "depend_on"));
        assert!(metadata.iter().all(|entry| entry.carries_step_handle));
    }

    #[test]
    fn canonical_chain_metadata_distinguishes_chain_kinds_per_receiver() {
        let metadata = canonical_chain_metadata();

        assert_eq!(metadata[0].receiver, BuildSemanticTypeFamily::StepHandle);
        assert_eq!(metadata[0].kind, BuildSemanticChainKind::StepDependency);
        assert_eq!(metadata[1].receiver, BuildSemanticTypeFamily::RunHandle);
        assert_eq!(metadata[1].kind, BuildSemanticChainKind::RunDependency);
        assert_eq!(metadata[2].receiver, BuildSemanticTypeFamily::InstallHandle);
        assert_eq!(metadata[2].kind, BuildSemanticChainKind::InstallDependency);
    }
}

/// The config-record shape a build API method accepts, or `None` for a method
/// whose record is not yet schema-checked.
///
/// The evaluator reads config fields one at a time by name, so an unknown field
/// used to be silently ignored: a `build.fol` that wrote `optimze` got the
/// default and no diagnostic. That also made the frozen `build.fol` spellings
/// unenforceable, since any spelling was
/// accepted. Methods listed here reject a field their shape does not declare.
pub fn config_shape_for_method(method: &str) -> Option<BuildSemanticRecordShape> {
    let name = match method {
        "add_exe" => "ExeConfig",
        "add_static_lib" => "StaticLibConfig",
        "add_shared_lib" => "SharedLibConfig",
        "add_test" => "TestConfig",
        "add_c_import" => "CImportConfig",
        "set_abi_version" => "AbiVersionConfig",
        "add_abi_export" => "AbiExportConfig",
        "add_abi_const" => "AbiConstConfig",
        "export_abi_module" => "AbiModuleConfig",
        "require_fol" => "BuildRequireFolConfig",
        "add_dep" => "BuildDependencyConfig",
        "override_dep" => "BuildOverrideDepConfig",
        _ => return None,
    };
    canonical_artifact_config_shapes()
        .into_iter()
        .chain(canonical_build_context_config_shapes())
        .find(|shape| shape.name == name)
}

/// Every field name a method's shape declares, in declaration order.
pub fn config_shape_field_names(method: &str) -> Option<Vec<String>> {
    config_shape_for_method(method)
        .map(|shape| shape.fields.into_iter().map(|field| field.name).collect())
}

#[cfg(test)]
mod config_shape_tests {
    use super::{config_shape_field_names, config_shape_for_method};

    #[test]
    fn schema_checked_methods_resolve_to_their_canonical_shape() {
        assert_eq!(
            config_shape_for_method("add_exe").map(|shape| shape.name),
            Some("ExeConfig".to_string())
        );
        assert_eq!(
            config_shape_for_method("add_c_import").map(|shape| shape.name),
            Some("CImportConfig".to_string())
        );
        assert_eq!(
            config_shape_for_method("add_dep").map(|shape| shape.name),
            Some("BuildDependencyConfig".to_string())
        );
        assert_eq!(
            config_shape_for_method("override_dep").map(|shape| shape.name),
            Some("BuildOverrideDepConfig".to_string())
        );
        // A method without a shape is not schema-checked, and says so by
        // returning nothing rather than an empty list -- an empty list would
        // reject every field.
        assert!(config_shape_for_method("add_system_lib").is_none());
        assert!(config_shape_field_names("add_system_lib").is_none());
    }

    #[test]
    fn artifact_configs_accept_exactly_the_frozen_field_set() {
        assert_eq!(
            config_shape_field_names("add_exe"),
            Some(vec![
                "name".to_string(),
                "root".to_string(),
                "fol_model".to_string(),
                "target".to_string(),
                "optimize".to_string(),
                "board".to_string(),
            ])
        );
        // The whole C-import record. Adding a field here means adding it
        // to the checked-in fixture in the same change.
        assert_eq!(
            config_shape_field_names("add_c_import"),
            Some(vec![
                "alias".to_string(),
                "header".to_string(),
                "extra_headers".to_string(),
                "provider".to_string(),
                "provider_kind".to_string(),
                "default_error".to_string(),
                "handles".to_string(),
                "buffers".to_string(),
                "routines".to_string(),
                "target".to_string(),
                "dialect".to_string(),
                "compiler".to_string(),
                "sysroot".to_string(),
                "include_roots".to_string(),
                "system_include_roots".to_string(),
                "library_paths".to_string(),
                "provider_dependencies".to_string(),
                "defines".to_string(),
                "system_headers".to_string(),
            ])
        );
    }

    #[test]
    fn canonical_signatures_cover_options_dependency_record_and_abi_methods() {
        let graph = super::canonical_graph_method_signatures();
        let target = graph
            .iter()
            .find(|sig| sig.name == "standard_target")
            .unwrap();
        let optimize = graph
            .iter()
            .find(|sig| sig.name == "standard_optimize")
            .unwrap();
        let option = graph.iter().find(|sig| sig.name == "option").unwrap();
        assert_eq!(
            target.returns,
            Some(super::BuildSemanticTypeFamily::TargetOptionHandle)
        );
        assert_eq!(
            optimize.returns,
            Some(super::BuildSemanticTypeFamily::OptimizeOptionHandle)
        );
        assert_eq!(
            option.returns,
            Some(super::BuildSemanticTypeFamily::OptionHandle)
        );
        assert!(graph.iter().any(|sig| {
            sig.name == "dependency"
                && sig.params.len() == 1
                && sig.params[0].shape == super::BuildSemanticParameterShape::Record
        }));

        let handles = super::canonical_handle_method_signatures();
        for name in [
            "set_abi_version",
            "add_abi_export",
            "add_abi_const",
            "add_abi_handles",
            "export_abi_module",
        ] {
            let sig = handles
                .iter()
                .find(|sig| {
                    sig.receiver == super::BuildSemanticTypeFamily::ArtifactHandle
                        && sig.name == name
                })
                .expect("artifact ABI signature should exist");
            assert_eq!(
                sig.returns,
                Some(super::BuildSemanticTypeFamily::ArtifactHandle)
            );
            assert!(sig.chainable);
        }
    }
}
