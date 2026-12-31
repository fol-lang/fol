use crate::eval::BuildEvaluationOperation;
use crate::runtime::{
    BuildRuntimeArtifactDependencyCImport, BuildRuntimeDependencyExport,
    BuildRuntimeDependencyQuery, BuildRuntimeExportedCImport, BuildRuntimeGeneratedFile,
};
use std::collections::BTreeMap;

// ---- Execution output container ---

#[derive(Debug, Clone, Default)]
pub struct ExecutionOutput {
    pub operations: Vec<BuildEvaluationOperation>,
    pub generated_files: Vec<BuildRuntimeGeneratedFile>,
    pub dependency_exports: Vec<BuildRuntimeDependencyExport>,
    pub dependency_queries: Vec<BuildRuntimeDependencyQuery>,
    pub exported_c_imports: Vec<BuildRuntimeExportedCImport>,
    pub artifact_dependency_c_imports: Vec<BuildRuntimeArtifactDependencyCImport>,
    pub run_steps: BTreeMap<String, crate::graph::BuildArtifactRef>,
    pub loaded_build_files: Vec<String>,
}
