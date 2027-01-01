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
        let mut segments = import_target.split('/').filter(|part| !part.is_empty());
        let candidate = store_root.join(segments.next().unwrap_or_default());
        let std_root = self.config.std_root.as_deref().map(std::fs::canonicalize);
        if let (Ok(candidate), Some(Ok(std_root))) = (std::fs::canonicalize(&candidate), std_root) {
            if candidate == std_root && self.config.allowed_std_submodules.is_some() {
                let loaded = self.load_dependency_root(&std_root, Some(store_root))?;
                let rest: Vec<&str> = segments.collect();
                let subpath = (!rest.is_empty()).then(|| rest.join("::"));
                return Ok((loaded, subpath));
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
        let links = store_root
            .as_deref()
            .and_then(|store_root| self.package_session.links_of(store_root));
        let found = fol_package::declared_dependency_root(
            store_root.as_deref(),
            links.as_deref(),
            &active.canonical_root,
            active.package_name.as_deref(),
            dep,
        );
        let is_standard =
            dep.source_kind == PackageDependencySourceKind::Internal && dep.target == "standard";
        let dep_root = match found {
            Some(found) => {
                if found.is_declared_path {
                    if let Err(error) =
                        confine_local_dependency(store_root.as_deref(), &active, dep, &found.root)
                    {
                        return Some(Err(error));
                    }
                }
                found.root
            }
            None if is_standard => {
                let std_root = PathBuf::from(self.config.std_root.as_deref()?);
                if !std_root.join("build.fol").is_file() {
                    return None;
                }
                std_root
            }
            None => {
                let is_linked = links.is_some_and(|links| {
                    let name = active.package_name.as_deref();
                    links.lookup(&active.canonical_root, name, alias)
                        != fol_package::LinkLookup::UnknownDependent
                });
                return is_linked.then(|| {
                    Err(ResolverError::new(
                        ResolverErrorKind::InvalidInput,
                        format!(
                            "the package directory '{}' does not exist",
                            store_root.unwrap_or_default().join(alias).display()
                        ),
                    ))
                });
            }
        };
        Some(
            self.load_dependency_root(&dep_root, store_root.as_deref())
                .map(|loaded| (loaded, subpath)),
        )
    }

    /// Loads the package at `root`, the standard library without the modules
    /// that nothing uses.
    fn load_dependency_root(
        &mut self,
        root: &Path,
        store_root: Option<&Path>,
    ) -> Result<LoadedPackage, ResolverError> {
        let canonical = std::fs::canonicalize(root).ok();
        let std_root = self
            .config
            .std_root
            .as_deref()
            .map(PathBuf::from)
            .filter(|std_root| {
                canonical.is_some() && std::fs::canonicalize(std_root).ok() == canonical
            });
        let is_standard = std_root.is_some();
        let mut prepared = match (std_root, self.config.allowed_std_submodules.as_ref()) {
            (Some(std_root), Some(allowed)) => {
                let excluded_dirs: Vec<PathBuf> = std::fs::read_dir(&std_root)
                    .into_iter()
                    .flatten()
                    .flatten()
                    .map(|entry| entry.path())
                    .filter(|path| {
                        path.is_dir()
                            && path
                                .file_name()
                                .and_then(|name| name.to_str())
                                .is_some_and(|name| !allowed.contains(name))
                    })
                    .collect();
                self.package_session
                    .load_formal_package_directory_filtered(
                        &std_root,
                        store_root,
                        &excluded_dirs,
                        Some(allowed),
                    )?
            }
            _ => self
                .package_session
                .load_formal_package_directory(root, store_root)?,
        };
        if is_standard {
            prepared.identity.source_kind = fol_package::PackageSourceKind::Standard;
        }
        self.load_prepared_package(prepared)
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

/// Refuses a declared path that leads a package of the store out of itself.
fn confine_local_dependency(
    store_root: Option<&Path>,
    active: &ActivePackageDeps,
    dependency: &PackageDependencyDecl,
    root: &Path,
) -> Result<(), ResolverError> {
    let canonical =
        |path: &Path| std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !store_root.is_some_and(|store| active.canonical_root.starts_with(canonical(store))) {
        return Ok(());
    }
    let alias = &dependency.alias;
    if Path::new(&dependency.target).is_absolute() {
        return Err(ResolverError::new(
            ResolverErrorKind::InvalidInput,
            format!(
                "remote or store package local dependency '{alias}' cannot use absolute path '{}'",
                dependency.target
            ),
        ));
    }
    if !canonical(root).starts_with(&active.canonical_root) {
        return Err(ResolverError::new(
            ResolverErrorKind::InvalidInput,
            format!(
                "remote or store package local dependency '{alias}' escapes package root '{}'",
                active.canonical_root.display()
            ),
        ));
    }
    Ok(())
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
