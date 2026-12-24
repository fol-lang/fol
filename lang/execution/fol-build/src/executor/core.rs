use crate::eval::{BuildEvaluationError, BuildEvaluationErrorKind, BuildEvaluationOperationKind};
use fol_lexer::lexer::stage3::Elements;
use fol_parser::ast::{
    AstNode, CallSurface, FolType, LoopCondition, ParsedPackage, SyntaxIndex, SyntaxOrigin,
    WhenCase,
};
use fol_stream::FileStream;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use super::output::ExecutionOutput;
use super::types::{ExecValue, HelperParam, HelperRoutine};

pub(super) const MAX_EVAL_DEPTH: usize = 256;
pub(super) const MAX_SCOPE_SIZE: usize = 10_000;

pub(super) fn is_valid_identifier(name: &str) -> bool {
    let mut chars = name.chars();
    match chars.next() {
        Some(c) if c.is_ascii_lowercase() => {}
        _ => return false,
    }
    chars.all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

fn is_known_build_handle_type(name: &str) -> bool {
    matches!(
        name,
        "Artifact"
            | "Module"
            | "Step"
            | "Run"
            | "Install"
            | "Dependency"
            | "DependencyModule"
            | "DependencyArtifact"
            | "DependencyStep"
            | "DependencyGeneratedOutput"
            | "DependencyCImport"
            | "GeneratedFile"
            | "SourceFile"
            | "SourceDir"
            | "PkgConfig"
            | "SystemLibrary"
    )
}

pub(super) fn extract_param_type_name(annotation: &FolType) -> Option<String> {
    if annotation.is_builtin_str() {
        return Some("str".to_string());
    }
    match annotation {
        FolType::Bool => Some("bol".to_string()),
        FolType::Named { name, .. } if is_known_build_handle_type(name) => Some(name.clone()),
        _ => None,
    }
}

pub(super) fn validate_helper_arg_type(
    param_name: &str,
    expected: &str,
    value: &ExecValue,
) -> Result<(), BuildEvaluationError> {
    let ok = match expected {
        "str" => matches!(value, ExecValue::Str(_)),
        "bol" => matches!(value, ExecValue::Bool(_)),
        "Artifact" => matches!(value, ExecValue::Artifact(_)),
        "Module" => matches!(value, ExecValue::Module { .. }),
        "Step" => matches!(value, ExecValue::Step { .. }),
        "Run" => matches!(value, ExecValue::Run { .. }),
        "Install" => matches!(value, ExecValue::Install { .. }),
        "Dependency" => matches!(value, ExecValue::Dependency { .. }),
        "DependencyModule" => matches!(value, ExecValue::DependencyModule { .. }),
        "DependencyArtifact" => matches!(value, ExecValue::DependencyArtifact { .. }),
        "DependencyStep" => matches!(value, ExecValue::DependencyStep { .. }),
        "DependencyGeneratedOutput" => matches!(
            value,
            ExecValue::GeneratedFile {
                provenance: crate::api::PathHandleProvenance::DependencyGenerated,
                ..
            }
        ),
        "DependencyCImport" => matches!(value, ExecValue::DependencyCImport { .. }),
        "GeneratedFile" => matches!(value, ExecValue::GeneratedFile { .. }),
        "SourceFile" => matches!(value, ExecValue::SourceFile { .. }),
        "SourceDir" => matches!(value, ExecValue::SourceDir { .. }),
        "PkgConfig" => matches!(value, ExecValue::PkgConfig { .. }),
        "SystemLibrary" => matches!(value, ExecValue::SystemLibrary { .. }),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!("build helper parameter '{param_name}' expected type '{expected}'"),
        ))
    }
}

pub(super) fn qualify_build_symbol(module_prefix: &str, name: &str) -> String {
    if module_prefix.is_empty() {
        name.to_string()
    } else {
        format!("{module_prefix}::{name}")
    }
}

pub(super) fn reject_unresolved_type(
    annotation: &fol_parser::ast::FolType,
) -> Result<(), BuildEvaluationError> {
    if annotation.is_builtin_str() {
        return Ok(());
    }
    let name = match annotation {
        FolType::Named { name, .. } => {
            if is_known_build_handle_type(name) {
                return Ok(());
            }
            name.clone()
        }
        FolType::QualifiedNamed { path } => path.joined(),
        _ => return Ok(()),
    };
    Err(BuildEvaluationError::new(
        BuildEvaluationErrorKind::InvalidInput,
        format!("could not resolve type '{name}'"),
    ))
}

struct BuildModuleLoadState {
    helpers: BTreeMap<String, HelperRoutine>,
    module_aliases_by_prefix: BTreeMap<String, BTreeMap<String, String>>,
    module_consts: Vec<(String, AstNode)>,
    loaded_files: BTreeSet<String>,
    visited_modules: BTreeSet<String>,
    visiting_files: Vec<PathBuf>,
    build_entry: Option<(Vec<AstNode>, Arc<SyntaxIndex>)>,
}

fn parse_build_module_file(path: &Path) -> Result<ParsedPackage, BuildEvaluationError> {
    let path_str = path.to_str().ok_or_else(|| {
        BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!("build module path '{}' is not valid UTF-8", path.display()),
        )
    })?;
    let mut stream = FileStream::from_file(path_str).map_err(|error| {
        BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!(
                "could not open build module '{}': {}",
                path.display(),
                error
            ),
        )
    })?;
    let mut lexer = Elements::init(&mut stream);
    let mut parser = fol_parser::ast::AstParser::new();
    parser.parse_package(&mut lexer).map_err(|diagnostics| {
        parse_failure(
            format!("build module '{}'", path.display()),
            diagnostics.first(),
        )
    })
}

fn parse_failure(
    subject: String,
    first: Option<&fol_diagnostics::Diagnostic>,
) -> BuildEvaluationError {
    let message = first.map_or("unknown parse error", |diagnostic| &diagnostic.message);
    let origin = first
        .and_then(|diagnostic| diagnostic.primary_location())
        .map(|location| SyntaxOrigin {
            file: location.file.as_deref().map(Into::into),
            line: location.line,
            column: location.column,
            length: location.length.unwrap_or(1),
        });
    BuildEvaluationError::new(
        BuildEvaluationErrorKind::InvalidInput,
        format!("{subject} failed to parse: {message}"),
    )
    .or_origin(origin)
}

fn resolve_local_build_module_files(
    canonical_package_root: &Path,
    importing_file: &Path,
    alias: &str,
    raw_target: &str,
) -> Result<(String, Vec<PathBuf>), BuildEvaluationError> {
    let trimmed = raw_target.trim();
    if trimmed.is_empty() {
        return Err(BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!("build import '{alias}' has an empty target path"),
        ));
    }
    let rel_path = Path::new(trimmed);
    if rel_path.is_absolute() {
        return Err(BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!("build import '{alias}' path '{trimmed}' must be relative to the package root"),
        ));
    }
    let base_dir = importing_file
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or(canonical_package_root);
    let candidate = base_dir.join(rel_path);

    let files = if candidate.is_file() {
        vec![candidate]
    } else if candidate.with_extension("fol").is_file() {
        vec![candidate.with_extension("fol")]
    } else if candidate.is_dir() {
        let mut entries = std::fs::read_dir(&candidate)
            .map_err(|error| {
                BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    format!(
                        "could not read build module directory '{}': {error}",
                        candidate.display()
                    ),
                )
            })?
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| {
                path.is_file()
                    && path.extension().and_then(|ext| ext.to_str()) == Some("fol")
                    && path.file_name().and_then(|name| name.to_str()) != Some("build.fol")
            })
            .collect::<Vec<_>>();
        entries.sort();
        if entries.is_empty() {
            return Err(BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!(
                    "build import '{alias}' directory '{}' contains no '.fol' modules",
                    candidate.display()
                ),
            ));
        }
        entries
    } else {
        return Err(BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!(
                "build import '{alias}' could not find local module '{trimmed}' from '{}'",
                importing_file.display()
            ),
        ));
    };

    let mut canonical_files = Vec::with_capacity(files.len());
    for file in files {
        let canonical = file.canonicalize().map_err(|error| {
            BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!(
                    "could not canonicalize build module '{}': {error}",
                    file.display()
                ),
            )
        })?;
        if !canonical.starts_with(canonical_package_root) {
            return Err(BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!(
                    "build import '{alias}' path '{trimmed}' escapes package root '{}'",
                    canonical_package_root.display()
                ),
            ));
        }
        canonical_files.push(canonical);
    }

    let first_rel = canonical_files[0]
        .strip_prefix(canonical_package_root)
        .unwrap_or(&canonical_files[0]);
    let module_id = if canonical_files.len() == 1 {
        first_rel
            .with_extension("")
            .to_string_lossy()
            .replace('\\', "/")
    } else {
        first_rel
            .parent()
            .unwrap_or(first_rel)
            .to_string_lossy()
            .replace('\\', "/")
    };

    Ok((module_id, canonical_files))
}

fn load_build_module_package(
    package: &ParsedPackage,
    current_file: &Path,
    canonical_package_root: &Path,
    module_prefix: &str,
    state: &mut BuildModuleLoadState,
) -> Result<(), BuildEvaluationError> {
    let mut local_aliases: BTreeMap<String, String> = BTreeMap::new();
    let syntax = Arc::new(package.syntax_index.clone());

    for unit in &package.source_units {
        for item in &unit.items {
            if let AstNode::UseDecl {
                name,
                path_type,
                import_target,
                path_segments,
                ..
            } = &item.node
            {
                let origin = syntax.origin(item.node_id).cloned();
                if !matches!(path_type, FolType::Location { .. }) {
                    return Err(BuildEvaluationError::new(
                        BuildEvaluationErrorKind::InvalidInput,
                        format!(
                            "build script only supports local 'loc' imports; cannot import '{name}'"
                        ),
                    )
                    .or_origin(origin));
                }
                let raw_target = if !path_segments.is_empty() {
                    path_segments
                        .iter()
                        .map(|seg| seg.spelling.as_str())
                        .collect::<Vec<_>>()
                        .join("/")
                } else {
                    import_target.clone()
                };
                let (target_module_id, target_files) = resolve_local_build_module_files(
                    canonical_package_root,
                    current_file,
                    name,
                    &raw_target,
                )
                .map_err(|error| error.or_origin(origin.clone()))?;
                local_aliases.insert(name.clone(), target_module_id.clone());

                for file in target_files {
                    if state.visiting_files.contains(&file) {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!("cyclic build module import involving '{}'", file.display()),
                        )
                        .or_origin(origin));
                    }
                    state.loaded_files.insert(file.display().to_string());
                    let file_key = file.display().to_string();
                    if !state.visited_modules.insert(file_key) {
                        continue;
                    }
                    state.visiting_files.push(file.clone());
                    let parsed_sub = parse_build_module_file(&file)?;
                    load_build_module_package(
                        &parsed_sub,
                        &file,
                        canonical_package_root,
                        &target_module_id,
                        state,
                    )?;
                    state.visiting_files.pop();
                }
            }
        }
    }

    state
        .module_aliases_by_prefix
        .entry(module_prefix.to_string())
        .or_default()
        .extend(local_aliases.clone());

    let combined_aliases = state
        .module_aliases_by_prefix
        .get(module_prefix)
        .cloned()
        .unwrap_or_default();

    for unit in &package.source_units {
        for item in &unit.items {
            let origin = syntax.origin(item.node_id).cloned();
            match &item.node {
                AstNode::ProDecl { name, body, .. }
                    if name == "build" && module_prefix.is_empty() =>
                {
                    state.build_entry = Some((body.clone(), Arc::clone(&syntax)));
                }
                AstNode::FunDecl {
                    name, params, body, ..
                }
                | AstNode::ProDecl {
                    name, params, body, ..
                } if !(name == "build" && module_prefix.is_empty()) => {
                    let mut helper_params = Vec::with_capacity(params.len());
                    for param in params {
                        reject_unresolved_type(&param.param_type)
                            .map_err(|error| error.or_origin(origin.clone()))?;
                        helper_params.push(HelperParam {
                            name: param.name.clone(),
                            expected_type: extract_param_type_name(&param.param_type),
                        });
                    }
                    state.helpers.insert(
                        qualify_build_symbol(module_prefix, name),
                        HelperRoutine {
                            params: helper_params,
                            body: body.clone(),
                            module_prefix: module_prefix.to_string(),
                            module_aliases: combined_aliases.clone(),
                            syntax: Arc::clone(&syntax),
                        },
                    );
                }
                AstNode::VarDecl {
                    name,
                    value,
                    type_hint,
                    ..
                } => {
                    if let Some(type_hint) = type_hint {
                        reject_unresolved_type(type_hint)
                            .map_err(|error| error.or_origin(origin))?;
                    }
                    if let Some(value) = value.as_deref() {
                        state
                            .module_consts
                            .push((qualify_build_symbol(module_prefix, name), value.clone()));
                    }
                }
                _ => {}
            }
        }
    }

    Ok(())
}

// ---- Main executor ---

#[derive(Debug, Clone)]
pub(super) enum ControlFlow {
    Continue,
    Break,
    Return(Option<ExecValue>),
}

#[derive(Clone)]
pub struct BuildBodyExecutor {
    pub(super) scope: BTreeMap<String, ExecValue>,
    pub(super) helpers: BTreeMap<String, HelperRoutine>,
    pub(super) module_aliases_by_prefix: BTreeMap<String, BTreeMap<String, String>>,
    pub(super) module_consts: BTreeMap<String, ExecValue>,
    pub(super) current_module_prefix: String,
    pub(super) current_module_aliases: BTreeMap<String, String>,
    pub(super) output: ExecutionOutput,
    pub(super) build_path_str: String,
    pub(super) package_root_str: String,
    pub(super) install_prefix_str: String,
    pub(super) next_run_index: usize,
    pub(super) next_install_index: usize,
    pub(super) last_value: Option<ExecValue>,
    /// Resolved values for standard options (target, optimize), used when evaluating `when` conditions.
    pub(super) resolved_inputs: BTreeMap<String, String>,
    pub(super) recursion_depth: usize,
    /// The origins of the file whose routine is running.
    pub(super) current_syntax: Arc<SyntaxIndex>,
    /// Where the statement that is running stands.
    pub(super) current_origin: Option<SyntaxOrigin>,
}

impl BuildBodyExecutor {
    /// Parse a build.fol file and create an executor ready to run the `build` routine.
    /// Returns None if no `build` entry is found.
    pub fn from_file(
        build_path: &Path,
    ) -> Result<Option<(BuildBodyExecutor, Vec<AstNode>)>, BuildEvaluationError> {
        let path_str = build_path.to_str().ok_or_else(|| {
            BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!(
                    "build file path '{}' is not valid UTF-8",
                    build_path.display()
                ),
            )
        })?;

        let mut stream = FileStream::from_file(path_str).map_err(|error| {
            BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!(
                    "could not open build file '{}': {}",
                    build_path.display(),
                    error
                ),
            )
        })?;

        let mut lexer = Elements::init(&mut stream);
        let mut parser = fol_parser::ast::AstParser::new();
        let parsed = parser.parse_package(&mut lexer).map_err(|diagnostics| {
            parse_failure(
                format!("build file '{}'", build_path.display()),
                diagnostics.first(),
            )
        })?;

        Self::from_parsed_package(&parsed, build_path)
    }

    /// Build an executor from an already-parsed package.
    /// Returns None if no `build` entry is found.
    pub fn from_parsed_package(
        package: &ParsedPackage,
        build_path: &Path,
    ) -> Result<Option<(BuildBodyExecutor, Vec<AstNode>)>, BuildEvaluationError> {
        let package_root = build_path.parent().unwrap_or_else(|| Path::new("."));
        let canonical_package_root = package_root
            .canonicalize()
            .unwrap_or_else(|_| package_root.to_path_buf());
        let mut state = BuildModuleLoadState {
            helpers: BTreeMap::new(),
            module_aliases_by_prefix: BTreeMap::new(),
            module_consts: Vec::new(),
            loaded_files: BTreeSet::new(),
            visited_modules: BTreeSet::new(),
            visiting_files: Vec::new(),
            build_entry: None,
        };
        if let Ok(canonical_build) = build_path.canonicalize() {
            state
                .loaded_files
                .insert(canonical_build.display().to_string());
            state.visiting_files.push(canonical_build);
        } else {
            state.loaded_files.insert(build_path.display().to_string());
        }
        load_build_module_package(package, build_path, &canonical_package_root, "", &mut state)?;

        let Some((body, current_syntax)) = state.build_entry else {
            return Ok(None);
        };

        let root_aliases = state
            .module_aliases_by_prefix
            .get("")
            .cloned()
            .unwrap_or_default();
        let output = ExecutionOutput {
            loaded_build_files: state.loaded_files.into_iter().collect(),
            ..ExecutionOutput::default()
        };

        let mut executor = BuildBodyExecutor {
            scope: BTreeMap::new(),
            helpers: state.helpers,
            module_aliases_by_prefix: state.module_aliases_by_prefix,
            module_consts: BTreeMap::new(),
            current_module_prefix: String::new(),
            current_module_aliases: root_aliases,
            output,
            build_path_str: build_path.display().to_string(),
            package_root_str: package_root.display().to_string(),
            install_prefix_str: package_root.join(".fol/install").display().to_string(),
            next_run_index: 0,
            next_install_index: 0,
            last_value: None,
            resolved_inputs: BTreeMap::new(),
            recursion_depth: 0,
            current_syntax,
            current_origin: None,
        };

        for (const_key, const_expr) in state.module_consts {
            if let Some(value) = executor.eval_expr(&const_expr)? {
                executor.module_consts.insert(const_key, value);
            }
        }

        Ok(Some((executor, body)))
    }

    /// Execute the build routine body and return the collected output.
    pub fn execute(mut self, body: &[AstNode]) -> Result<ExecutionOutput, BuildEvaluationError> {
        let _ = self.exec_body(body)?;
        Ok(self.output)
    }

    /// Set resolved option values used when evaluating `when` conditions.
    pub fn with_resolved_inputs(mut self, inputs: BTreeMap<String, String>) -> Self {
        self.resolved_inputs = inputs;
        self
    }

    pub fn with_install_prefix(mut self, install_prefix: impl Into<String>) -> Self {
        self.install_prefix_str = install_prefix.into();
        self
    }

    pub(super) fn with_recursion_guard<T>(
        &mut self,
        f: impl FnOnce(&mut Self) -> Result<T, BuildEvaluationError>,
    ) -> Result<T, BuildEvaluationError> {
        self.recursion_depth += 1;
        if self.recursion_depth > MAX_EVAL_DEPTH {
            self.recursion_depth -= 1;
            return Err(BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!("build script exceeded maximum recursion depth ({MAX_EVAL_DEPTH})"),
            ));
        }
        let result = f(self);
        self.recursion_depth -= 1;
        result
    }

    pub(super) fn exec_body(
        &mut self,
        stmts: &[AstNode],
    ) -> Result<ControlFlow, BuildEvaluationError> {
        self.with_recursion_guard(|this| {
            for stmt in stmts {
                let origin = this.statement_origin(stmt);
                let enclosing = std::mem::replace(&mut this.current_origin, origin);
                let flow = this.exec_stmt(stmt);
                let origin = std::mem::replace(&mut this.current_origin, enclosing);
                match flow.map_err(|error| error.or_origin(origin))? {
                    ControlFlow::Continue => {}
                    flow @ (ControlFlow::Break | ControlFlow::Return(_)) => return Ok(flow),
                }
            }
            Ok(ControlFlow::Continue)
        })
    }

    /// The place of the call a statement makes, or of the statement itself.
    fn statement_origin(&self, stmt: &AstNode) -> Option<SyntaxOrigin> {
        let subject = match stmt {
            AstNode::VarDecl {
                value: Some(value), ..
            }
            | AstNode::Return {
                value: Some(value), ..
            } => value.as_ref(),
            other => other,
        };
        subject
            .syntax_id()
            .or_else(|| subject.min_syntax_id())
            .or_else(|| stmt.syntax_id())
            .and_then(|id| self.current_syntax.origin(id).cloned())
            .or_else(|| self.current_origin.clone())
    }

    pub(super) fn exec_stmt(
        &mut self,
        stmt: &AstNode,
    ) -> Result<ControlFlow, BuildEvaluationError> {
        match stmt {
            AstNode::VarDecl {
                name,
                value,
                type_hint,
                ..
            } => {
                if let Some(type_hint) = type_hint {
                    reject_unresolved_type(type_hint)?;
                }
                let Some(value) = value.as_deref() else {
                    self.last_value = None;
                    return Ok(ControlFlow::Continue);
                };
                if let Some(v) = self.eval_expr(value)? {
                    if !is_valid_identifier(name) {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!(
                                "invalid variable name '{}': names must match [a-z][a-z0-9_-]*",
                                name
                            ),
                        ));
                    }
                    if self.scope.len() >= MAX_SCOPE_SIZE {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!("build script exceeded maximum scope size ({MAX_SCOPE_SIZE})"),
                        ));
                    }
                    self.scope.insert(name.clone(), v.clone());
                    self.last_value = Some(v);
                } else {
                    self.last_value = None;
                }
                Ok(ControlFlow::Continue)
            }

            AstNode::FunctionCall {
                surface: CallSurface::DotIntrinsic,
                name: _,
                args: _,
                ..
            } => {
                self.last_value = self.eval_expr(stmt)?;
                Ok(ControlFlow::Continue)
            }

            AstNode::Return { value, .. } => {
                let returned = if let Some(value) = value.as_deref() {
                    self.eval_expr(value)?
                } else {
                    None
                };
                self.last_value = None;
                Ok(ControlFlow::Return(returned))
            }

            AstNode::Break => {
                self.last_value = None;
                Ok(ControlFlow::Break)
            }

            AstNode::When {
                expr,
                cases,
                default,
            } => {
                let flow = self.exec_when(expr, cases, default.as_deref())?;
                self.last_value = None;
                Ok(flow)
            }

            AstNode::Loop {
                condition, body, ..
            } => {
                let flow = self.exec_loop(condition, body)?;
                self.last_value = None;
                Ok(flow)
            }

            other => {
                self.last_value = self.eval_expr(other)?;
                Ok(ControlFlow::Continue)
            }
        }
    }

    pub(super) fn exec_when(
        &mut self,
        expr: &AstNode,
        cases: &[WhenCase],
        default: Option<&[AstNode]>,
    ) -> Result<ControlFlow, BuildEvaluationError> {
        if cases.is_empty() {
            if self.eval_condition(expr)? {
                if let Some(default_body) = default {
                    return self.exec_body(default_body);
                }
            }
            return Ok(ControlFlow::Continue);
        }

        let subject = self.eval_when_value(expr)?;
        for case in cases {
            if let WhenCase::Case { condition, body } = case {
                let case_value = self.eval_when_value(condition)?;
                if matches!(
                    (&subject, &case_value),
                    (Some(subject), Some(case_value)) if subject == case_value
                ) {
                    return self.exec_body(body);
                }
            }
        }
        if let Some(default_body) = default {
            return self.exec_body(default_body);
        }
        Ok(ControlFlow::Continue)
    }

    pub(super) fn exec_loop(
        &mut self,
        condition: &LoopCondition,
        body: &[AstNode],
    ) -> Result<ControlFlow, BuildEvaluationError> {
        match condition {
            LoopCondition::Iteration { var, iterable, .. } => {
                let items = self.eval_iterable(iterable)?;
                for item in items {
                    if self.scope.len() >= MAX_SCOPE_SIZE {
                        return Err(BuildEvaluationError::new(
                            BuildEvaluationErrorKind::InvalidInput,
                            format!("build script exceeded maximum scope size ({MAX_SCOPE_SIZE})"),
                        ));
                    }
                    self.scope.insert(var.clone(), item);
                    match self.exec_body(body)? {
                        ControlFlow::Continue => {}
                        ControlFlow::Break => break,
                        ControlFlow::Return(value) => return Ok(ControlFlow::Return(value)),
                    }
                }
            }
            LoopCondition::Condition(_) => {
                return Err(BuildEvaluationError::new(
                    BuildEvaluationErrorKind::InvalidInput,
                    "condition-based loops are not supported in build evaluation",
                ));
            }
        }
        Ok(ControlFlow::Continue)
    }

    pub(super) fn exec_body_with_return(
        &mut self,
        stmts: &[AstNode],
    ) -> Result<Option<ExecValue>, BuildEvaluationError> {
        match self.exec_body(stmts)? {
            ControlFlow::Return(value) => Ok(value),
            ControlFlow::Continue | ControlFlow::Break => Ok(self.last_value.clone()),
        }
    }

    pub(super) fn append_step_dependencies(
        &mut self,
        step_name: &str,
        depends_on: &[String],
    ) -> Result<(), BuildEvaluationError> {
        let Some(op) = self
            .output
            .operations
            .iter_mut()
            .rev()
            .find(|op| match &op.kind {
                BuildEvaluationOperationKind::Step(r) => r.name == step_name,
                BuildEvaluationOperationKind::AddRun(r) => r.name == step_name,
                BuildEvaluationOperationKind::InstallArtifact(r) => r.name == step_name,
                _ => false,
            })
        else {
            return Err(BuildEvaluationError::new(
                BuildEvaluationErrorKind::InvalidInput,
                format!("unknown chained step '{step_name}'"),
            ));
        };
        match &mut op.kind {
            BuildEvaluationOperationKind::Step(r) => {
                r.depends_on.extend(depends_on.iter().cloned())
            }
            BuildEvaluationOperationKind::AddRun(r) => {
                r.depends_on.extend(depends_on.iter().cloned())
            }
            BuildEvaluationOperationKind::InstallArtifact(r) => {
                r.depends_on.extend(depends_on.iter().cloned())
            }
            _ => {}
        }
        Ok(())
    }

    pub(super) fn unsupported(&self, name: &str) -> BuildEvaluationError {
        BuildEvaluationError::new(
            BuildEvaluationErrorKind::Unsupported,
            format!(
                "unsupported build API call in '{}': {}",
                self.build_path_str,
                name.trim()
            ),
        )
    }

    pub(super) fn invalid_config(
        &self,
        method: &str,
        detail: impl Into<String>,
    ) -> BuildEvaluationError {
        BuildEvaluationError::new(
            BuildEvaluationErrorKind::InvalidInput,
            format!("{method} config is invalid: {}", detail.into()),
        )
    }
}
