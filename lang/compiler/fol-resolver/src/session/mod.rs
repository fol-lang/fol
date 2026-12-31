use crate::{
    collect, imports,
    model::{ResolvedProgram, ResolvedWorkspace},
    traverse, ResolverError, ResolverErrorKind, ResolverResult,
};
use fol_package::{
    effective_std_root, PackageDependencyDecl, PackageDependencySourceKind, PackageSession,
    PreparedPackage,
};
use fol_parser::ast::ParsedPackage;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[cfg(test)]
mod tests;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolverConfig {
    pub std_root: Option<String>,
    pub package_store_root: Option<String>,
    /// Checked C imports whose namespaces this program may reach.
    ///
    /// Loaded from `.folabi.json` manifests before resolution, so a `pkg`
    /// import naming one of these aliases resolves to a synthesized namespace
    /// rather than being looked up in the package store.
    pub c_imports: Vec<fol_abi::ImportedInterface>,
    /// Optional demand-driven filter restricting which bundled `std` submodules
    /// are parsed and resolved when the entry package does not reference all of `std`.
    pub allowed_std_submodules: Option<std::collections::BTreeSet<String>>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PackageSourceKind {
    Entry,
    Local,
    Standard,
    Package,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct PackageIdentity {
    pub source_kind: PackageSourceKind,
    pub canonical_root: String,
    pub display_name: String,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LoadedPackage {
    pub identity: PackageIdentity,
    pub prepared: PreparedPackage,
    pub program: Arc<ResolvedProgram>,
}

#[derive(Debug, Clone)]
struct ActivePackageDeps {
    package_name: Option<String>,
    canonical_root: PathBuf,
    dependencies: Vec<PackageDependencyDecl>,
}

pub(crate) fn scoped_store_slot_name(parent_id: &str, alias: &str) -> String {
    let sanitized_parent: String = parent_id
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '_' | '-') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    format!("{sanitized_parent}__{alias}")
}

#[derive(Debug)]
pub struct ResolverSession {
    config: ResolverConfig,
    package_session: PackageSession,
    loaded_packages: BTreeMap<PackageIdentity, LoadedPackage>,
    pub(crate) loading_stack: Vec<PackageIdentity>,
    package_deps_stack: Vec<ActivePackageDeps>,
    /// Nesting depth of ghost and proof declarations being traversed; the
    /// ghost-only built-in type names resolve only inside them.
    pub(crate) ghost_depth: usize,
    /// The failures in the declaration being traversed.
    pub(crate) failures: Vec<ResolverError>,
}

impl ResolverSession {
    pub fn new() -> Self {
        Self::with_config(ResolverConfig::default())
    }

    pub fn with_config(config: ResolverConfig) -> Self {
        let config = ResolverConfig {
            std_root: effective_std_root(config.std_root.as_deref()),
            ..config
        };
        Self {
            package_session: PackageSession::with_config(package_config_from_resolver(&config)),
            config,
            loaded_packages: BTreeMap::new(),
            loading_stack: Vec::new(),
            package_deps_stack: Vec::new(),
            ghost_depth: 0,
            failures: Vec::new(),
        }
    }

    pub fn config(&self) -> &ResolverConfig {
        &self.config
    }

    /// Has packages parsed without the bodies that `plan` leaves out.
    pub fn set_body_plan(&mut self, plan: Arc<fol_parser::outline::BodyPlan>) {
        self.package_session.set_body_plan(plan);
    }

    pub fn cached_package_count(&self) -> usize {
        self.loaded_packages.len()
    }

    #[cfg(test)]
    pub(crate) fn loading_depth(&self) -> usize {
        self.loading_stack.len()
    }

    pub fn resolve_package(&mut self, syntax: ParsedPackage) -> ResolverResult<ResolvedProgram> {
        let prepared = self
            .package_session
            .prepare_entry_package(syntax)
            .map_err(|error| ResolverError::from(error).split())?;
        self.resolve_prepared_package(prepared)
    }

    pub fn resolve_package_workspace(
        &mut self,
        syntax: ParsedPackage,
    ) -> ResolverResult<ResolvedWorkspace> {
        let prepared = self
            .package_session
            .prepare_entry_package(syntax)
            .map_err(|error| ResolverError::from(error).split())?;
        self.resolve_prepared_workspace(prepared)
    }

    pub fn resolve_prepared_package(
        &mut self,
        prepared: PreparedPackage,
    ) -> ResolverResult<ResolvedProgram> {
        self.resolve_prepared_workspace(prepared)
            .map(|workspace| ResolvedProgram::clone(&workspace.entry_package().program))
    }

    pub fn resolve_prepared_workspace(
        &mut self,
        prepared: PreparedPackage,
    ) -> ResolverResult<ResolvedWorkspace> {
        let entry_identity = resolver_package_identity(&prepared.identity);
        let entry_deps = Self::active_deps_for_prepared(&prepared);
        self.package_deps_stack.push(entry_deps);
        let entry_program =
            self.resolve_parsed_package(prepared.syntax.clone(), Some(entry_identity.clone()));
        self.package_deps_stack.pop();
        let entry_program = entry_program.map_err(|errors| {
            errors
                .into_iter()
                .flat_map(ResolverError::split)
                .collect::<Vec<_>>()
        })?;

        Ok(ResolvedWorkspace::new(
            entry_identity,
            prepared,
            Arc::new(entry_program),
            self.loaded_packages.values().cloned().collect::<Vec<_>>(),
        ))
    }

    fn active_deps_for_prepared(prepared: &PreparedPackage) -> ActivePackageDeps {
        let root = PathBuf::from(&prepared.identity.canonical_root);
        if let Some(meta) = &prepared.metadata {
            return ActivePackageDeps {
                package_name: Some(meta.name.clone()),
                canonical_root: root,
                dependencies: meta.dependencies.clone(),
            };
        }
        let mut cursor = root.as_path();
        loop {
            let build_path = cursor.join("build.fol");
            if build_path.is_file() {
                if let Ok(meta) = fol_package::parse_package_metadata_from_build(&build_path) {
                    return ActivePackageDeps {
                        package_name: Some(meta.name),
                        canonical_root: cursor.to_path_buf(),
                        dependencies: meta.dependencies,
                    };
                }
                break;
            }
            let Some(parent) = cursor.parent() else {
                break;
            };
            cursor = parent;
        }
        ActivePackageDeps {
            package_name: None,
            canonical_root: root,
            dependencies: Vec::new(),
        }
    }

    pub(crate) fn resolve_parsed_package(
        &mut self,
        syntax: impl Into<Arc<ParsedPackage>>,
        current_identity: Option<PackageIdentity>,
    ) -> ResolverResult<ResolvedProgram> {
        let pushed_identity = if let Some(identity) = current_identity {
            if self.loading_stack.contains(&identity) {
                return Err(vec![self.import_cycle_error(&identity)]);
            }
            self.loading_stack.push(identity);
            true
        } else {
            false
        };

        let result = (|| {
            let mut program = ResolvedProgram::new(syntax);
            let has_build_units = program.build_source_units().next().is_some();
            let stdlib_scope = program.init_build_stdlib_scope();
            if has_build_units && stdlib_scope.is_none() {
                return Err(vec![ResolverError::new(
                    ResolverErrorKind::Internal,
                    "build stdlib scope could not be initialized for a package with build units",
                )]);
            }
            crate::inject::inject_build_stdlib_types(&mut program);
            if self.loading_stack.len() <= 1 {
                crate::c_import::inject_c_import_namespaces(&mut program, &self.config.c_imports);
            }
            collect::collect_top_level_symbols(&mut program)
                .and_then(|_| imports::resolve_import_targets(self, &mut program))
                .and_then(|_| traverse::collect_routine_scopes(self, &mut program))
                .map(|_| program)
        })();

        if pushed_identity {
            self.loading_stack.pop();
        }

        result
    }

    pub(crate) fn cached_package(&self, identity: &PackageIdentity) -> Option<&LoadedPackage> {
        self.loaded_packages.get(identity)
    }

    pub(crate) fn cache_package(&mut self, package: LoadedPackage) {
        self.loaded_packages
            .insert(package.identity.clone(), package);
    }

    pub(crate) fn load_package_from_directory(
        &mut self,
        directory: &Path,
        source_kind: PackageSourceKind,
    ) -> Result<LoadedPackage, ResolverError> {
        let prepared = self
            .package_session
            .load_directory_package(directory, package_source_kind(source_kind))?;
        self.load_prepared_package(prepared)
    }

    #[cfg(test)]
    pub(crate) fn load_package_from_store_target(
        &mut self,
        store_root: &Path,
        import_target: &str,
    ) -> Result<LoadedPackage, ResolverError> {
        let (loaded, _) =
            self.load_package_and_subpath_from_store_target(store_root, import_target)?;
        Ok(loaded)
    }

    pub(crate) fn load_package_and_subpath_from_store_target(
        &mut self,
        store_root: &Path,
        import_target: &str,
    ) -> Result<(LoadedPackage, Option<String>), ResolverError> {
        if let (Some(std_root_str), Some(allowed)) = (
            self.config.std_root.as_deref(),
            self.config.allowed_std_submodules.as_ref(),
        ) {
            let mut segments = import_target.split('/').filter(|s| !s.is_empty());
            if let Some(first) = segments.next() {
                let candidate = store_root.join(first);
                let canon_cand = std::fs::canonicalize(&candidate).ok();
                let canon_std = std::fs::canonicalize(std_root_str).ok();
                if canon_cand.is_some() && canon_cand == canon_std {
                    let std_root = PathBuf::from(std_root_str);
                    let mut excluded_dirs = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(&std_root) {
                        for entry in entries.flatten() {
                            let path = entry.path();
                            if path.is_dir() {
                                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                                    if !allowed.contains(name) {
                                        excluded_dirs.push(path);
                                    }
                                }
                            }
                        }
                    }
                    let prepared = self
                        .package_session
                        .load_formal_package_directory_filtered(
                            &std_root,
                            Some(store_root),
                            &excluded_dirs,
                            Some(allowed),
                        )?;
                    let loaded = self.load_prepared_package(prepared)?;
                    let rest: Vec<&str> = segments.collect();
                    let subpath = (!rest.is_empty()).then(|| rest.join("::"));
                    return Ok((loaded, subpath));
                }
            }
        }
        let (prepared, subpath) = self
            .package_session
            .load_package_and_subpath_from_store_target(store_root, import_target)?;
        let loaded = self.load_prepared_package(prepared)?;
        Ok((loaded, subpath))
    }

    pub(crate) fn has_active_declared_dependency(&self, alias: &str) -> bool {
        self.package_deps_stack
            .last()
            .is_some_and(|active| active.dependencies.iter().any(|dep| dep.alias == alias))
    }

    pub(crate) fn scoped_store_target_for_active_package(
        &self,
        store_root: &Path,
        import_target: &str,
    ) -> Option<String> {
        let parent_name = self.package_deps_stack.last()?.package_name.as_deref()?;
        let segments: Vec<&str> = import_target
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let &alias = segments.first()?;
        if fol_package::is_unsafe_path_segment(alias) {
            return None;
        }
        let scoped_slot = scoped_store_slot_name(parent_name, alias);
        if !store_root.join(&scoped_slot).join("build.fol").is_file() {
            return None;
        }
        if segments.len() > 1 {
            Some(format!("{scoped_slot}/{}", segments[1..].join("/")))
        } else {
            Some(scoped_slot)
        }
    }

    pub(crate) fn resolve_declared_dependency_target(
        &mut self,
        import_target: &str,
    ) -> Option<Result<(LoadedPackage, Option<String>), ResolverError>> {
        let segments: Vec<&str> = import_target
            .split('/')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .collect();
        let &alias = segments.first()?;
        let subpath = (segments.len() > 1).then(|| segments[1..].join("::"));
        let active = self.package_deps_stack.last()?.clone();
        let dep = active.dependencies.iter().find(|dep| dep.alias == alias)?;
        let store_root = self.config.package_store_root.clone().map(PathBuf::from);
        match dep.source_kind {
            PackageDependencySourceKind::Local => {
                let target_path = Path::new(&dep.target);
                let confined_to_root = store_root.as_deref().is_some_and(|store| {
                    let canon_store =
                        std::fs::canonicalize(store).unwrap_or_else(|_| store.to_path_buf());
                    active.canonical_root.starts_with(&canon_store)
                });
                let direct_root = if target_path.is_absolute() {
                    target_path.to_path_buf()
                } else {
                    active.canonical_root.join(target_path)
                };
                let store_candidate = store_root
                    .as_deref()
                    .filter(|_| !fol_package::is_unsafe_path_segment(alias))
                    .and_then(|store| {
                        active
                            .package_name
                            .as_deref()
                            .map(|parent_name| {
                                store.join(scoped_store_slot_name(parent_name, alias))
                            })
                            .filter(|scoped| scoped.join("build.fol").is_file())
                            .or_else(|| {
                                let unscoped = store.join(alias);
                                unscoped.join("build.fol").is_file().then_some(unscoped)
                            })
                            .map(|path| (path, false))
                    });
                let (dep_root, from_direct_target) = store_candidate.or_else(|| {
                    direct_root
                        .join("build.fol")
                        .is_file()
                        .then_some((direct_root, true))
                })?;
                if confined_to_root && from_direct_target {
                    if target_path.is_absolute() {
                        return Some(Err(ResolverError::new(
                            crate::ResolverErrorKind::InvalidInput,
                            format!(
                                "remote or store package local dependency '{}' cannot use absolute path '{}'",
                                alias, dep.target
                            ),
                        )));
                    }
                    let canonical_dep =
                        std::fs::canonicalize(&dep_root).unwrap_or_else(|_| dep_root.clone());
                    if !canonical_dep.starts_with(&active.canonical_root) {
                        return Some(Err(ResolverError::new(
                            crate::ResolverErrorKind::InvalidInput,
                            format!(
                                "remote or store package local dependency '{}' escapes package root '{}'",
                                alias,
                                active.canonical_root.display()
                            ),
                        )));
                    }
                }
                let result = self
                    .package_session
                    .load_formal_package_directory(&dep_root, store_root.as_deref())
                    .map_err(ResolverError::from)
                    .and_then(|prepared| self.load_prepared_package(prepared))
                    .map(|loaded| (loaded, subpath));
                Some(result)
            }
            PackageDependencySourceKind::Git => {
                let store_root = store_root.as_deref()?;
                if fol_package::is_unsafe_path_segment(alias) {
                    return None;
                }
                let dep_root = active
                    .package_name
                    .as_deref()
                    .map(|parent_name| store_root.join(scoped_store_slot_name(parent_name, alias)))
                    .filter(|scoped| scoped.join("build.fol").is_file())
                    .or_else(|| {
                        let unscoped = store_root.join(alias);
                        unscoped.join("build.fol").is_file().then_some(unscoped)
                    })?;
                let result = self
                    .package_session
                    .load_formal_package_directory(&dep_root, Some(store_root))
                    .map_err(ResolverError::from)
                    .and_then(|prepared| self.load_prepared_package(prepared))
                    .map(|loaded| (loaded, subpath));
                Some(result)
            }
            PackageDependencySourceKind::Internal if dep.target == "standard" => {
                if store_root.as_deref().is_some_and(|root| {
                    active.package_name.as_deref().is_some_and(|parent_name| {
                        root.join(scoped_store_slot_name(parent_name, alias))
                            .join("build.fol")
                            .is_file()
                    }) || root.join(alias).join("build.fol").is_file()
                }) {
                    return None;
                }
                let std_root = PathBuf::from(self.config.std_root.as_deref()?);
                if !std_root.join("build.fol").is_file() {
                    return None;
                }
                let result = if let Some(allowed) = &self.config.allowed_std_submodules {
                    let mut excluded_dirs = Vec::new();
                    if let Ok(entries) = std::fs::read_dir(&std_root) {
                        for entry in entries.flatten() {
                            let path = entry.path();
                            if path.is_dir() {
                                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                                    if !allowed.contains(name) {
                                        excluded_dirs.push(path);
                                    }
                                }
                            }
                        }
                    }
                    self.package_session.load_formal_package_directory_filtered(
                        &std_root,
                        store_root.as_deref(),
                        &excluded_dirs,
                        Some(allowed),
                    )
                } else {
                    self.package_session
                        .load_formal_package_directory(&std_root, store_root.as_deref())
                }
                .map_err(ResolverError::from)
                .and_then(|prepared| self.load_prepared_package(prepared))
                .map(|loaded| (loaded, subpath));
                Some(result)
            }
            _ => None,
        }
    }

    pub(crate) fn load_prepared_package_pub(
        &mut self,
        prepared: fol_package::PreparedPackage,
    ) -> Result<LoadedPackage, ResolverError> {
        self.load_prepared_package(prepared)
    }

    fn load_prepared_package(
        &mut self,
        prepared: fol_package::PreparedPackage,
    ) -> Result<LoadedPackage, ResolverError> {
        let identity = resolver_package_identity(&prepared.identity);

        if self.loading_stack.contains(&identity) {
            return Err(self.import_cycle_error(&identity));
        }

        if let Some(cached) = self.cached_package(&identity) {
            return Ok(cached.clone());
        }

        self.loading_stack.push(identity.clone());
        self.package_deps_stack
            .push(Self::active_deps_for_prepared(&prepared));

        let loaded_result: Result<LoadedPackage, ResolverError> = (|| {
            let program = self
                .resolve_parsed_package(prepared.syntax.clone(), None)
                .map_err(|errors| {
                    let root = &prepared.identity.canonical_root;
                    let suppressed = errors.len().saturating_sub(1);
                    let Some(first) = errors.into_iter().next() else {
                        return ResolverError::new(
                            ResolverErrorKind::Internal,
                            format!("resolver failed to load package root '{root}'"),
                        );
                    };
                    let origin = first.origin().cloned();
                    let loc_suffix = origin
                        .as_ref()
                        .and_then(|o| {
                            o.file
                                .as_deref()
                                .map(|f| format!(" at {f}:{}:{}", o.line, o.column))
                        })
                        .unwrap_or_default();
                    let mut message = format!(
                        "imported package '{root}' failed to load{loc_suffix}: {}",
                        first.message()
                    );
                    if suppressed > 0 {
                        message.push_str(&format!(
                            " (and {suppressed} further error{} in that package)",
                            if suppressed == 1 { "" } else { "s" }
                        ));
                    }
                    match origin {
                        Some(origin) => ResolverError::with_origin(first.kind(), message, origin),
                        None => ResolverError::new(first.kind(), message),
                    }
                })?;
            Ok(LoadedPackage {
                identity,
                prepared,
                program: Arc::new(program),
            })
        })();

        self.package_deps_stack.pop();
        self.loading_stack.pop();

        let loaded = loaded_result?;
        self.cache_package(loaded.clone());
        Ok(loaded)
    }

    fn import_cycle_error(&self, next: &PackageIdentity) -> ResolverError {
        let cycle = self
            .loading_stack
            .iter()
            .map(|identity| identity.canonical_root.as_str())
            .chain(std::iter::once(next.canonical_root.as_str()))
            .collect::<Vec<_>>()
            .join(" -> ");
        ResolverError::new(
            ResolverErrorKind::ImportCycle,
            format!("import cycle detected while loading package roots: {cycle}"),
        )
    }
}

impl Default for ResolverSession {
    fn default() -> Self {
        Self::new()
    }
}

pub(crate) fn package_source_kind(
    source_kind: PackageSourceKind,
) -> fol_package::PackageSourceKind {
    match source_kind {
        PackageSourceKind::Entry => fol_package::PackageSourceKind::Entry,
        PackageSourceKind::Local => fol_package::PackageSourceKind::Local,
        PackageSourceKind::Standard => fol_package::PackageSourceKind::Standard,
        PackageSourceKind::Package => fol_package::PackageSourceKind::Package,
    }
}

pub(crate) fn package_config_from_resolver(config: &ResolverConfig) -> fol_package::PackageConfig {
    fol_package::PackageConfig {
        std_root: config.std_root.clone(),
        package_store_root: config.package_store_root.clone(),
        package_cache_root: None,
        package_git_cache_root: None,
    }
}

pub(crate) fn resolver_package_identity(
    identity: &fol_package::PackageIdentity,
) -> PackageIdentity {
    PackageIdentity {
        source_kind: match identity.source_kind {
            fol_package::PackageSourceKind::Entry => PackageSourceKind::Entry,
            fol_package::PackageSourceKind::Local => PackageSourceKind::Local,
            fol_package::PackageSourceKind::Standard => PackageSourceKind::Standard,
            fol_package::PackageSourceKind::Package => PackageSourceKind::Package,
        },
        canonical_root: identity.canonical_root.clone(),
        display_name: identity.display_name.clone(),
    }
}
