use crate::{
    build_dependency::{
        evaluate_package_build_file, project_dependency_surface_from_eval,
        resolve_library_source_plan, DependencyBuildSurfaceSet,
    },
    metadata::PackageDependencySourceKind,
    PackageBuildDefinition, PackageBuildMode, PackageConfig, PackageError, PackageErrorKind,
    PackageIdentity, PackageSourceKind, PreparedPackage,
};
use fol_parser::ast::{parse_planned_sources, ParsedPackage, UsePathSegment};
use fol_parser::outline::BodyPlan;
use fol_stream::{load_sources, Source, SourceType};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug)]
pub struct PackageSession {
    config: PackageConfig,
    prepared_packages: BTreeMap<PackageIdentity, PreparedPackage>,
    loading_stack: Vec<PackageIdentity>,
    plan: Option<Arc<BodyPlan>>,
}

impl PackageSession {
    pub fn new() -> Self {
        Self::with_config(PackageConfig::default())
    }

    pub fn with_config(config: PackageConfig) -> Self {
        let config = PackageConfig {
            std_root: config.effective_std_root(),
            ..config
        };
        Self {
            config,
            prepared_packages: BTreeMap::new(),
            loading_stack: Vec::new(),
            plan: None,
        }
    }

    pub fn config(&self) -> &PackageConfig {
        &self.config
    }

    /// Has packages parsed without the bodies that `plan` leaves out.
    pub fn set_body_plan(&mut self, plan: Arc<BodyPlan>) {
        self.plan = Some(plan);
    }

    pub fn cached_package_count(&self) -> usize {
        self.prepared_packages.len()
    }

    pub fn prepare_entry_package(
        &self,
        syntax: ParsedPackage,
    ) -> Result<PreparedPackage, PackageError> {
        let inferred_root = infer_package_root(&syntax)?;
        let display_name = inferred_root
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(fol_stream::sanitize_package_name)
            .unwrap_or_else(|| "root".to_string());
        Ok(PreparedPackage::new(
            PackageIdentity {
                source_kind: PackageSourceKind::Entry,
                canonical_root: inferred_root.to_string_lossy().to_string(),
                display_name,
            },
            syntax,
        ))
    }

    pub fn load_directory_package(
        &mut self,
        directory: &Path,
        source_kind: PackageSourceKind,
    ) -> Result<PreparedPackage, PackageError> {
        let canonical_root = canonical_directory_root(directory, source_kind)?;
        reject_formal_package_roots_for_directory_imports(canonical_root.as_path(), source_kind)?;
        let display_name = canonical_root
            .file_name()
            .and_then(|name| name.to_str())
            .and_then(fol_stream::sanitize_package_name)
            .ok_or_else(|| {
                PackageError::new(
                    PackageErrorKind::InvalidInput,
                    format!(
                        "could not derive a package name from '{}'",
                        canonical_root.display()
                    ),
                )
            })?;
        let identity = PackageIdentity {
            source_kind,
            canonical_root: canonical_root.to_string_lossy().to_string(),
            display_name: display_name.clone(),
        };

        self.begin_loading(&identity)?;

        if let Some(cached) = self.cached_package(&identity).cloned() {
            self.finish_loading();
            return Ok(cached);
        }

        let prepared_result = parse_planned_directory_package_syntax(
            canonical_root.as_path(),
            &display_name,
            source_kind,
            self.plan.as_deref(),
        )
        .map(|syntax| PreparedPackage::new(identity.clone(), syntax));

        self.finish_loading();

        let prepared = prepared_result?;
        self.cache_package(prepared.clone());
        Ok(prepared)
    }

    pub fn load_package_from_store(
        &mut self,
        store_root: &Path,
        path_segments: &[UsePathSegment],
    ) -> Result<PreparedPackage, PackageError> {
        let spelled = path_segments
            .iter()
            .map(|segment| segment.spelling.as_str())
            .collect::<Vec<_>>()
            .join("/");
        reject_escaping_store_target(&spelled)?;
        let target_root = resolve_directory_path(store_root, path_segments);
        let canonical_root =
            canonical_directory_root(target_root.as_path(), PackageSourceKind::Package)?;
        let canonical_root_str = canonical_root.to_string_lossy().to_string();
        if let Some(cached) =
            self.cached_package_by_root(PackageSourceKind::Package, &canonical_root_str)
        {
            return Ok(cached);
        }
        let build_path = canonical_root.join("build.fol");
        if !build_path.is_file() {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "the package '{}' is missing its build file '{}'",
                    canonical_root.display(),
                    build_path.display()
                ),
            ));
        }

        self.load_formal_package_root(
            canonical_root.as_path(),
            canonical_root_str,
            PackageSourceKind::Package,
            Some(store_root),
            false,
        )
    }

    pub fn load_package_from_store_target(
        &mut self,
        store_root: &Path,
        import_target: &str,
    ) -> Result<PreparedPackage, PackageError> {
        self.load_package_and_subpath_from_store_target(store_root, import_target)
            .map(|(prepared, _)| prepared)
    }

    pub fn load_package_and_subpath_from_store_target(
        &mut self,
        store_root: &Path,
        import_target: &str,
    ) -> Result<(PreparedPackage, Option<String>), PackageError> {
        reject_escaping_store_target(import_target)?;
        let segments: Vec<&str> = import_target
            .split('/')
            .map(str::trim)
            .filter(|segment| !segment.is_empty())
            .collect();
        for prefix_len in (1..=segments.len()).rev() {
            let prefix = segments[..prefix_len].join("/");
            let candidate_root = resolve_directory_target(store_root, &prefix);
            if candidate_root.join("build.fol").is_file() {
                let canonical_root =
                    canonical_directory_root(candidate_root.as_path(), PackageSourceKind::Package)?;
                let canonical_root_str = canonical_root.to_string_lossy().to_string();
                let prepared = if let Some(cached) =
                    self.cached_package_by_root(PackageSourceKind::Package, &canonical_root_str)
                {
                    cached
                } else {
                    self.load_formal_package_root(
                        canonical_root.as_path(),
                        canonical_root_str,
                        PackageSourceKind::Package,
                        Some(store_root),
                        false,
                    )?
                };
                let subpath =
                    (prefix_len < segments.len()).then(|| segments[prefix_len..].join("::"));
                return Ok((prepared, subpath));
            }
        }

        let target_root = resolve_directory_target(store_root, import_target);
        let canonical_root =
            canonical_directory_root(target_root.as_path(), PackageSourceKind::Package)?;
        let build_path = canonical_root.join("build.fol");
        Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "the package '{}' is missing its build file '{}'",
                canonical_root.display(),
                build_path.display()
            ),
        ))
    }

    pub fn load_materialized_package(
        &mut self,
        package_root: &Path,
    ) -> Result<PreparedPackage, PackageError> {
        let canonical_root = canonical_directory_root(package_root, PackageSourceKind::Package)?;
        let canonical_root_str = canonical_root.to_string_lossy().to_string();
        self.load_formal_package_root(
            canonical_root.as_path(),
            canonical_root_str,
            PackageSourceKind::Package,
            None,
            true,
        )
    }

    pub fn load_formal_package_directory(
        &mut self,
        package_root: &Path,
        store_root: Option<&Path>,
    ) -> Result<PreparedPackage, PackageError> {
        self.load_formal_package_directory_filtered(package_root, store_root, &[], None)
    }

    pub fn load_formal_package_directory_filtered(
        &mut self,
        package_root: &Path,
        store_root: Option<&Path>,
        extra_excluded_dirs: &[PathBuf],
        keep_root_uses: Option<&BTreeSet<String>>,
    ) -> Result<PreparedPackage, PackageError> {
        let canonical_root = canonical_directory_root(package_root, PackageSourceKind::Package)?;
        let canonical_root_str = canonical_root.to_string_lossy().to_string();
        self.load_formal_package_root_filtered(
            canonical_root.as_path(),
            canonical_root_str,
            PackageSourceKind::Package,
            store_root,
            false,
            extra_excluded_dirs,
            keep_root_uses,
        )
    }

    pub fn load_internal_standard_package(&mut self) -> Result<PreparedPackage, PackageError> {
        let std_root = self.config.std_root.clone().ok_or_else(|| {
            let bundled = crate::bundled_std_root();
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "internal dependency 'standard' requires bundled std at '{}' or an explicit --std-root <DIR> override",
                    bundled.display()
                ),
            )
        })?;
        self.load_directory_package(Path::new(&std_root), PackageSourceKind::Standard)
    }

    #[cfg(test)]
    pub(crate) fn loading_depth(&self) -> usize {
        self.loading_stack.len()
    }

    pub(crate) fn cached_package(&self, identity: &PackageIdentity) -> Option<&PreparedPackage> {
        self.prepared_packages.get(identity)
    }

    fn cached_package_by_root(
        &self,
        source_kind: PackageSourceKind,
        canonical_root: &str,
    ) -> Option<PreparedPackage> {
        self.prepared_packages
            .iter()
            .find_map(|(identity, package)| {
                (identity.source_kind == source_kind && identity.canonical_root == canonical_root)
                    .then(|| package.clone())
            })
    }

    pub(crate) fn cache_package(&mut self, package: PreparedPackage) {
        self.prepared_packages
            .insert(package.identity.clone(), package);
    }

    pub(crate) fn begin_loading(&mut self, identity: &PackageIdentity) -> Result<(), PackageError> {
        if self.loading_stack.contains(identity) {
            return Err(self.import_cycle_error(identity));
        }
        self.loading_stack.push(identity.clone());
        Ok(())
    }

    pub(crate) fn finish_loading(&mut self) {
        self.loading_stack.pop();
    }

    fn import_cycle_error(&self, next: &PackageIdentity) -> PackageError {
        let cycle = self
            .loading_stack
            .iter()
            .map(|identity| identity.canonical_root.as_str())
            .chain(std::iter::once(next.canonical_root.as_str()))
            .collect::<Vec<_>>()
            .join(" -> ");
        PackageError::new(
            PackageErrorKind::ImportCycle,
            format!("package import cycle detected while loading package roots: {cycle}"),
        )
    }

    fn load_formal_package_root(
        &mut self,
        canonical_root: &Path,
        canonical_root_str: String,
        source_kind: PackageSourceKind,
        store_root: Option<&Path>,
        restrict_local_to_root: bool,
    ) -> Result<PreparedPackage, PackageError> {
        self.load_formal_package_root_filtered(
            canonical_root,
            canonical_root_str,
            source_kind,
            store_root,
            restrict_local_to_root,
            &[],
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn load_formal_package_root_filtered(
        &mut self,
        canonical_root: &Path,
        canonical_root_str: String,
        source_kind: PackageSourceKind,
        store_root: Option<&Path>,
        restrict_local_to_root: bool,
        extra_excluded_dirs: &[PathBuf],
        keep_root_uses: Option<&BTreeSet<String>>,
    ) -> Result<PreparedPackage, PackageError> {
        if let Some(cached) = self.cached_package_by_root(source_kind, &canonical_root_str) {
            return Ok(cached);
        }
        let build_path = canonical_root.join("build.fol");
        if !build_path.is_file() {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "the package '{}' is missing its build file '{}'",
                    canonical_root.display(),
                    build_path.display()
                ),
            ));
        }

        let metadata = crate::parse_package_metadata_from_build(build_path.as_path())?;
        let build = PackageBuildDefinition {
            mode: PackageBuildMode::ModernOnly,
        };
        let identity = PackageIdentity {
            source_kind,
            canonical_root: canonical_root_str,
            display_name: metadata.name.clone(),
        };

        let confined_to_root = restrict_local_to_root
            || store_root.is_some_and(|store| {
                let canon_store =
                    std::fs::canonicalize(store).unwrap_or_else(|_| store.to_path_buf());
                canonical_root.starts_with(&canon_store)
            });

        self.begin_loading(&identity)?;
        let prepared_result = self.load_formal_package_root_body(
            canonical_root,
            identity.clone(),
            metadata,
            build,
            source_kind,
            store_root,
            confined_to_root,
            extra_excluded_dirs,
            keep_root_uses,
        );
        self.finish_loading();

        let prepared = prepared_result?;
        self.cache_package(prepared.clone());
        Ok(prepared)
    }

    #[allow(clippy::too_many_arguments)]
    fn load_formal_package_root_body(
        &mut self,
        canonical_root: &Path,
        identity: PackageIdentity,
        metadata: crate::PackageMetadata,
        build: PackageBuildDefinition,
        source_kind: PackageSourceKind,
        store_root: Option<&Path>,
        confined_to_root: bool,
        extra_excluded_dirs: &[PathBuf],
        keep_root_uses: Option<&BTreeSet<String>>,
    ) -> Result<PreparedPackage, PackageError> {
        if let Some(cached) = self.cached_package(&identity).cloned() {
            return Ok(cached);
        }

        if confined_to_root {
            for dependency in metadata
                .dependencies
                .iter()
                .filter(|d| d.source_kind == PackageDependencySourceKind::Local)
            {
                let target_path = Path::new(&dependency.target);
                if target_path.is_absolute() {
                    return Err(PackageError::new(
                        PackageErrorKind::InvalidInput,
                        format!(
                            "remote or store package '{}' cannot declare absolute local dependency '{}' -> '{}'",
                            metadata.name, dependency.alias, dependency.target
                        ),
                    ));
                }
                let direct_root = canonical_root.join(target_path);
                let has_store_slot = store_root
                    .filter(|_| !crate::is_unsafe_path_segment(&dependency.alias))
                    .is_some_and(|store| {
                        let sanitized_parent: String = metadata
                            .name
                            .chars()
                            .map(|ch| {
                                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                                    ch
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        store
                            .join(format!("{sanitized_parent}__{}", dependency.alias))
                            .join("build.fol")
                            .is_file()
                            || store.join(&dependency.alias).join("build.fol").is_file()
                    });
                if !has_store_slot && direct_root.exists() {
                    let canonical_dep =
                        canonical_directory_root(&direct_root, PackageSourceKind::Package)?;
                    if !canonical_dep.starts_with(canonical_root) {
                        return Err(PackageError::new(
                            PackageErrorKind::InvalidInput,
                            format!(
                                "remote or store package '{}' local dependency '{}' escapes package root '{}'",
                                metadata.name,
                                dependency.alias,
                                canonical_root.display()
                            ),
                        ));
                    }
                }
            }
        }

        for dependency in metadata.dependencies.iter().filter(|dependency| {
            dependency.evaluation_mode == fol_build::DependencyBuildEvaluationMode::Eager
        }) {
            match dependency.source_kind {
                PackageDependencySourceKind::PackageStore => {
                    let Some(store_root) = store_root else {
                        return Err(PackageError::new(
                            PackageErrorKind::InvalidInput,
                            format!(
                                "eager package dependency '{}' target '{}' requires a package store root",
                                dependency.alias, dependency.target
                            ),
                        ));
                    };
                    let path_segments = dependency
                        .target
                        .split('/')
                        .filter(|segment| !segment.trim().is_empty())
                        .enumerate()
                        .map(|(index, part)| UsePathSegment {
                            separator: (index > 0)
                                .then_some(fol_parser::ast::UsePathSeparator::Slash),
                            spelling: part.to_string(),
                        })
                        .collect::<Vec<_>>();
                    self.load_package_from_store(store_root, &path_segments)?;
                }
                PackageDependencySourceKind::Local => {
                    let target_path = Path::new(&dependency.target);
                    if confined_to_root && target_path.is_absolute() {
                        return Err(PackageError::new(
                            PackageErrorKind::InvalidInput,
                            format!(
                                "remote or store package '{}' cannot declare absolute local dependency '{}' -> '{}'",
                                metadata.name, dependency.alias, dependency.target
                            ),
                        ));
                    }
                    let direct_root = if target_path.is_absolute() {
                        target_path.to_path_buf()
                    } else {
                        canonical_root.join(target_path)
                    };
                    let store_candidate = store_root
                        .filter(|_| !crate::is_unsafe_path_segment(&dependency.alias))
                        .and_then(|store| {
                            let sanitized_parent: String = metadata
                                .name
                                .chars()
                                .map(|ch| {
                                    if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                                        ch
                                    } else {
                                        '_'
                                    }
                                })
                                .collect();
                            let scoped =
                                store.join(format!("{sanitized_parent}__{}", dependency.alias));
                            if scoped.join("build.fol").is_file() {
                                Some((scoped, false))
                            } else {
                                let unscoped = store.join(&dependency.alias);
                                unscoped
                                    .join("build.fol")
                                    .is_file()
                                    .then_some((unscoped, false))
                            }
                        });
                    let candidate = store_candidate.or_else(|| {
                        direct_root
                            .join("build.fol")
                            .is_file()
                            .then_some((direct_root, true))
                    });
                    let Some((dep_root, from_direct_target)) = candidate else {
                        return Err(PackageError::new(
                            PackageErrorKind::InvalidInput,
                            format!(
                                "eager local dependency '{}' target '{}' is missing required build.fol",
                                dependency.alias, dependency.target
                            ),
                        ));
                    };
                    let canonical_dep =
                        canonical_directory_root(&dep_root, PackageSourceKind::Package)?;
                    if confined_to_root
                        && from_direct_target
                        && !canonical_dep.starts_with(canonical_root)
                    {
                        return Err(PackageError::new(
                            PackageErrorKind::InvalidInput,
                            format!(
                                "remote or store package '{}' local dependency '{}' escapes package root '{}'",
                                metadata.name,
                                dependency.alias,
                                canonical_root.display()
                            ),
                        ));
                    }
                    let canonical_dep_str = canonical_dep.to_string_lossy().to_string();
                    self.load_formal_package_root(
                        canonical_dep.as_path(),
                        canonical_dep_str,
                        PackageSourceKind::Package,
                        store_root,
                        confined_to_root && from_direct_target,
                    )?;
                }
                PackageDependencySourceKind::Git => {
                    if let Some(store_root) =
                        store_root.filter(|_| !crate::is_unsafe_path_segment(&dependency.alias))
                    {
                        let sanitized_parent: String = metadata
                            .name
                            .chars()
                            .map(|ch| {
                                if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                                    ch
                                } else {
                                    '_'
                                }
                            })
                            .collect();
                        let scoped_root =
                            store_root.join(format!("{sanitized_parent}__{}", dependency.alias));
                        let alias_root = if scoped_root.join("build.fol").is_file() {
                            scoped_root
                        } else {
                            store_root.join(&dependency.alias)
                        };
                        if alias_root.join("build.fol").is_file() {
                            let canonical_dep =
                                canonical_directory_root(&alias_root, PackageSourceKind::Package)?;
                            let canonical_dep_str = canonical_dep.to_string_lossy().to_string();
                            self.load_formal_package_root(
                                canonical_dep.as_path(),
                                canonical_dep_str,
                                PackageSourceKind::Package,
                                Some(store_root),
                                false,
                            )?;
                        }
                    }
                }
                PackageDependencySourceKind::Internal if dependency.target == "standard" => {
                    if store_root.is_some() {
                        self.load_internal_standard_package()?;
                    }
                }
                _ => {}
            }
        }

        let eval = evaluate_package_build_file(canonical_root)?;
        let mut source_plan = resolve_library_source_plan(canonical_root, &metadata.name, &eval)?;
        source_plan.excluded_dirs.extend(
            extra_excluded_dirs
                .iter()
                .map(|dir| std::fs::canonicalize(dir).unwrap_or_else(|_| dir.clone())),
        );
        let mut syntax = parse_filtered_directory_package_syntax(
            &source_plan.source_root,
            Some(canonical_root),
            &metadata.name,
            source_kind,
            &source_plan.excluded_files,
            &source_plan.excluded_dirs,
            &source_plan.exe_root_files,
            self.plan.as_deref(),
        )?;
        if let Some(allowed) = keep_root_uses {
            let root_lib = std::fs::canonicalize(canonical_root.join("lib.fol"))
                .unwrap_or_else(|_| canonical_root.join("lib.fol"));
            for unit in &mut syntax.source_units {
                let unit_path =
                    std::fs::canonicalize(&unit.path).unwrap_or_else(|_| PathBuf::from(&unit.path));
                if unit_path == root_lib {
                    unit.items.retain(|item| {
                        let mut inner = &item.node;
                        while let fol_parser::ast::AstNode::Commented { node, .. } = inner {
                            inner = node;
                        }
                        match inner {
                            fol_parser::ast::AstNode::UseDecl { name, .. } => {
                                allowed.contains(name)
                            }
                            _ => true,
                        }
                    });
                }
            }
        }
        let mut dependency_surfaces = DependencyBuildSurfaceSet::new();
        dependency_surfaces.add(project_dependency_surface_from_eval(
            &metadata.name,
            canonical_root,
            &syntax,
            &eval,
        )?);
        Ok(PreparedPackage::with_controls(
            identity,
            metadata,
            build,
            source_plan.exports,
            Some(dependency_surfaces),
            None,
            syntax,
        ))
    }
}

impl Default for PackageSession {
    fn default() -> Self {
        Self::new()
    }
}

pub fn infer_package_root(syntax: &ParsedPackage) -> Result<PathBuf, PackageError> {
    let mut parents = syntax
        .source_units
        .iter()
        .filter_map(|unit| Path::new(&unit.path).parent().map(Path::to_path_buf));

    let Some(mut common_root) = parents.next() else {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            "a package needs at least one source file",
        ));
    };

    for parent in parents {
        while !parent.starts_with(&common_root) {
            if !common_root.pop() {
                return Err(PackageError::new(
                    PackageErrorKind::Internal,
                    "the source files have no common package directory",
                ));
            }
        }
    }

    Ok(common_root)
}

pub fn parse_directory_package_syntax(
    root: &Path,
    display_name: &str,
    source_kind: PackageSourceKind,
) -> Result<ParsedPackage, PackageError> {
    parse_planned_directory_package_syntax(root, display_name, source_kind, None)
}

/// Parses a directory as `parse_directory_package_syntax` does, without the
/// bodies that `plan` leaves out.
pub fn parse_planned_directory_package_syntax(
    root: &Path,
    display_name: &str,
    source_kind: PackageSourceKind,
    plan: Option<&BodyPlan>,
) -> Result<ParsedPackage, PackageError> {
    parse_filtered_directory_package_syntax(
        root,
        None,
        display_name,
        source_kind,
        &BTreeSet::new(),
        &[],
        &BTreeSet::new(),
        plan,
    )
}

#[allow(clippy::too_many_arguments)]
fn parse_filtered_directory_package_syntax(
    root: &Path,
    formal_package_root: Option<&Path>,
    display_name: &str,
    _source_kind: PackageSourceKind,
    excluded_files: &BTreeSet<PathBuf>,
    excluded_dirs: &[PathBuf],
    exe_root_files: &BTreeSet<PathBuf>,
    plan: Option<&BodyPlan>,
) -> Result<ParsedPackage, PackageError> {
    if let Some(pkg_root) = formal_package_root {
        let canonical_pkg_root =
            std::fs::canonicalize(pkg_root).unwrap_or_else(|_| pkg_root.to_path_buf());
        let canonical_source_root = std::fs::canonicalize(root).map_err(|error| {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "could not find the source directory '{}': {}",
                    root.display(),
                    error
                ),
            )
        })?;
        if !canonical_source_root.starts_with(&canonical_pkg_root) {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "package source root '{}' escapes package root '{}'",
                    root.display(),
                    canonical_pkg_root.display()
                ),
            ));
        }
    }
    let root_str = root.to_str().ok_or_else(|| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("package root '{}' is not valid UTF-8", root.display()),
        )
    })?;
    let mut sources = Source::init_with_package(root_str, SourceType::Folder, display_name)
        .map_err(|error| {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                match error {
                    fol_stream::StreamError::NoSourceFiles => {
                        format!("the directory '{}' has no '.fol' files", root.display())
                    }
                    error => format!(
                        "could not read the sources in '{}': {error}",
                        root.display()
                    ),
                },
            )
        })?;
    if !excluded_files.is_empty() || !excluded_dirs.is_empty() {
        sources.retain(|source| {
            let path = Path::new(&source.path);
            let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
            !excluded_files.contains(&canonical)
                && !excluded_dirs.iter().any(|dir| canonical.starts_with(dir))
        });
    }
    if !exe_root_files.is_empty() {
        let non_exe_count = sources
            .iter()
            .filter(|source| {
                let path = Path::new(&source.path);
                let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                !exe_root_files.contains(&canonical)
                    && canonical
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_none_or(|n| n != "build.fol")
            })
            .count();
        if non_exe_count > 0 {
            sources.retain(|source| {
                let path = Path::new(&source.path);
                let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
                !exe_root_files.contains(&canonical)
            });
        }
    }
    if let Some(pkg_root) = formal_package_root {
        let build_path = pkg_root.join("build.fol");
        if build_path.is_file() {
            let canonical_build =
                std::fs::canonicalize(&build_path).unwrap_or_else(|_| build_path.clone());
            let already_present = sources.iter().any(|source| {
                let p = Path::new(&source.path);
                std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf()) == canonical_build
            });
            if !already_present {
                if let Some(build_str) = build_path.to_str() {
                    if let Ok(mut build_sources) =
                        Source::init_with_package(build_str, SourceType::File, display_name)
                    {
                        build_sources.append(&mut sources);
                        sources = build_sources;
                    }
                }
            }
        }
    }
    if sources.is_empty() {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "the package '{}' has no library source files",
                root.display()
            ),
        ));
    }
    let timings = std::env::var_os("FOL_TIMINGS").is_some();
    let t_stream_0 = std::time::Instant::now();
    let sources = load_sources(sources).map_err(|error| {
        let context = format!("could not read the package sources in '{}'", root.display());
        PackageError::from_stream(&error, &context)
    })?;
    let t_stream = t_stream_0.elapsed();
    let t_parse_0 = std::time::Instant::now();

    let mut parsed = parse_planned_sources(sources, plan).map_err(PackageError::from_syntax)?;
    if timings {
        eprintln!(
            "[fol-timings] pkg_parse={} stream={:.1}ms parse={:.1}ms",
            display_name,
            t_stream.as_secs_f64() * 1000.0,
            t_parse_0.elapsed().as_secs_f64() * 1000.0,
        );
    }
    mark_build_subdir_units_as_build(root, &mut parsed);
    Ok(parsed)
}

fn mark_build_subdir_units_as_build(root: &Path, parsed: &mut ParsedPackage) {
    if !root.join("build.fol").is_file() {
        return;
    }
    let build_dir = root.join("build");
    if !build_dir.is_dir() {
        return;
    }
    let canonical_build_dir = build_dir
        .canonicalize()
        .unwrap_or_else(|_| build_dir.clone());
    for unit in &mut parsed.source_units {
        if unit.kind == fol_parser::ast::ParsedSourceUnitKind::Build {
            continue;
        }
        let unit_path = Path::new(&unit.path);
        let in_build_dir = unit_path.starts_with(&build_dir)
            || unit_path
                .canonicalize()
                .ok()
                .is_some_and(|p| p.starts_with(&canonical_build_dir))
            || unit.path.starts_with("build/");
        if in_build_dir {
            unit.kind = fol_parser::ast::ParsedSourceUnitKind::Build;
        }
    }
}

pub fn canonical_directory_root(
    directory: &Path,
    source_kind: PackageSourceKind,
) -> Result<PathBuf, PackageError> {
    let metadata = std::fs::metadata(directory).map_err(|error| {
        let label = import_source_label(source_kind);
        if error.kind() == std::io::ErrorKind::NotFound {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!("the {label} '{}' does not exist", directory.display(),),
            )
        } else {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "could not read the {label} '{}': {}",
                    directory.display(),
                    error
                ),
            )
        }
    })?;

    if metadata.is_file() {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("'{}' must be a directory, not a file", directory.display(),),
        ));
    }

    if !metadata.is_dir() {
        let label = import_source_label(source_kind);
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("the {label} '{}' must be a directory", directory.display(),),
        ));
    }

    std::fs::canonicalize(directory).map_err(|error| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "could not resolve the {} '{}': {}",
                import_source_label(source_kind),
                directory.display(),
                error
            ),
        )
    })
}

/// A store target names a package inside the store. One that climbs out of it,
/// or starts from the filesystem root, would load whatever lives there under
/// the store's trust.
fn reject_escaping_store_target(target: &str) -> Result<(), PackageError> {
    if let Some(segment) = target
        .split(['/', '\\'])
        .find(|segment| crate::is_unsafe_path_segment(segment))
    {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package store target '{}' contains the path segment '{}', which would leave the package store",
                target.escape_debug(),
                segment.escape_debug()
            ),
        ));
    }
    if Path::new(target).is_absolute() || target.contains('\\') {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "package store target '{}' does not name a package inside the store",
                target.escape_debug()
            ),
        ));
    }
    Ok(())
}

pub fn resolve_directory_path(source_dir: &Path, path_segments: &[UsePathSegment]) -> PathBuf {
    let mut relative = PathBuf::new();
    for segment in path_segments {
        relative.push(&segment.spelling);
    }

    if relative.is_absolute() {
        relative
    } else {
        source_dir.join(relative)
    }
}

pub fn resolve_directory_target(source_dir: &Path, import_target: &str) -> PathBuf {
    let mut relative = PathBuf::new();
    for segment in import_target_segments(import_target) {
        relative.push(segment);
    }
    if relative.is_absolute() {
        relative
    } else {
        source_dir.join(relative)
    }
}

fn import_target_segments(import_target: &str) -> Vec<&str> {
    if import_target.contains("://") {
        return vec![import_target];
    }

    let mut parts = Vec::new();
    let mut start = 0usize;
    let bytes = import_target.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'/' {
            if start != i {
                parts.push(&import_target[start..i]);
            }
            start = i + 1;
            i += 1;
            continue;
        }

        if bytes[i] == b':' && i + 1 < bytes.len() && bytes[i + 1] == b':' {
            if start != i {
                parts.push(&import_target[start..i]);
            }
            start = i + 2;
            i += 2;
            continue;
        }

        i += 1;
    }

    if start < import_target.len() {
        parts.push(&import_target[start..]);
    }

    parts
}

fn import_source_label(source_kind: PackageSourceKind) -> &'static str {
    match source_kind {
        PackageSourceKind::Local => "imported directory",
        PackageSourceKind::Standard => "standard library directory",
        PackageSourceKind::Package => "package directory",
        PackageSourceKind::Entry => "source directory",
    }
}

fn reject_formal_package_roots_for_directory_imports(
    root: &Path,
    source_kind: PackageSourceKind,
) -> Result<(), PackageError> {
    if source_kind != PackageSourceKind::Local {
        return Ok(());
    }

    let build_path = root.join("build.fol");
    if build_path.is_file() {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "'{}' is a package with the build file '{}'; it must be imported with pkg instead of loc",
                root.display(),
                build_path.display()
            ),
        ));
    }

    Ok(())
}

#[cfg(test)]
mod tests;
