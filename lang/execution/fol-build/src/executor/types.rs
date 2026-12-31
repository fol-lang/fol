use crate::api::{BuildArtifactConfigValue, PathHandle, PathHandleClass, PathHandleProvenance};
use crate::artifact::BuildArtifactFolModel;
use crate::graph::{BuildArtifactKind, BuildArtifactRef};
use crate::runtime::BuildRuntimeGeneratedFileKind;

// ---- Extraction output types (public so eval.rs can build EvaluatedBuildProgram) ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecArtifact {
    pub name: String,
    /// Unknown for an artifact written as a plain name.
    pub kind: Option<BuildArtifactKind>,
    pub root_module: BuildArtifactConfigValue,
    pub fol_model: BuildArtifactFolModel,
    pub target: Option<BuildArtifactConfigValue>,
    pub optimize: Option<BuildArtifactConfigValue>,
}

impl ExecArtifact {
    pub fn reference(&self) -> BuildArtifactRef {
        BuildArtifactRef {
            name: self.name.clone(),
            kind: self.kind,
        }
    }
}

// ---- Internal value type for the execution scope ---

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ExecValue {
    Build,
    Graph,
    Target(String),
    Optimize(String),
    OptionRef {
        name: String,
        kind: crate::graph::BuildOptionKind,
    },
    Str(String),
    Bool(bool),
    Artifact(ExecArtifact),
    Module {
        name: String,
    },
    SourceFile {
        path: String,
        provenance: PathHandleProvenance,
    },
    SourceDir {
        path: String,
        provenance: PathHandleProvenance,
    },
    GeneratedFile {
        name: String,
        path: String,
        kind: BuildRuntimeGeneratedFileKind,
        provenance: PathHandleProvenance,
    },
    Step {
        name: String,
    },
    Run {
        name: String,
    },
    Install {
        name: String,
    },
    Dependency {
        alias: String,
    },
    SystemLibrary {
        request: crate::native::SystemLibraryRequest,
    },
    PkgConfig {
        package: String,
    },
    DependencyModule {
        alias: String,
        query_name: String,
    },
    DependencyArtifact {
        alias: String,
        query_name: String,
    },
    DependencyStep {
        alias: String,
        query_name: String,
    },
    DependencyCImport {
        alias: String,
        query_name: String,
    },
    List(Vec<ExecValue>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ResolvedPathHandle {
    pub descriptor: PathHandle,
    pub generated_name: Option<String>,
}

impl ResolvedPathHandle {
    pub fn file(relative_path: impl Into<String>, provenance: PathHandleProvenance) -> Self {
        Self {
            descriptor: PathHandle {
                class: PathHandleClass::File,
                provenance,
                relative_path: relative_path.into(),
            },
            generated_name: None,
        }
    }

    pub fn dir(relative_path: impl Into<String>, provenance: PathHandleProvenance) -> Self {
        Self {
            descriptor: PathHandle {
                class: PathHandleClass::Dir,
                provenance,
                relative_path: relative_path.into(),
            },
            generated_name: None,
        }
    }

    pub fn generated(
        relative_path: impl Into<String>,
        provenance: PathHandleProvenance,
        generated_name: impl Into<String>,
    ) -> Self {
        Self {
            descriptor: PathHandle {
                class: PathHandleClass::File,
                provenance,
                relative_path: relative_path.into(),
            },
            generated_name: Some(generated_name.into()),
        }
    }
}

// ---- Helper routine representation ---

#[derive(Debug, Clone)]
pub(super) struct HelperParam {
    pub(super) name: String,
    pub(super) expected_type: Option<String>,
}

#[derive(Debug, Clone)]
pub(super) struct HelperRoutine {
    pub(super) params: Vec<HelperParam>,
    pub(super) body: Vec<fol_parser::ast::AstNode>,
    pub(super) module_prefix: String,
    pub(super) module_aliases: std::collections::BTreeMap<String, String>,
    pub(super) syntax: std::sync::Arc<fol_parser::ast::SyntaxIndex>,
}
