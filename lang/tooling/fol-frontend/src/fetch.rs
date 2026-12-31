use crate::{
    FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult, FrontendConfig,
    FrontendError, FrontendResult, FrontendWorkspace,
};
use fol_package::{DependencyBuildEvaluationMode, PackageDependencySourceKind};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendPreparedPackage {
    pub root: PathBuf,
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendPackagePreparation {
    pub package_config: fol_package::PackageConfig,
    pub packages: Vec<FrontendPreparedPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ResolvedDependencyPackage {
    alias: String,
    root: PathBuf,
    name: String,
    version: String,
    source_kind: PackageDependencySourceKind,
    evaluation_mode: DependencyBuildEvaluationMode,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FetchResolution {
    preparation: FrontendPackagePreparation,
    resolved_packages: Vec<ResolvedDependencyPackage>,
    resolved_dependencies: Vec<ResolvedDependencyPackage>,
    lockfile: fol_package::PackageLockfile,
    lockfile_path: PathBuf,
    package_store_root: PathBuf,
    repaired_materializations: usize,
    collision_warnings: Vec<String>,
    transitive_warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct LockRevisionChange {
    alias: String,
    previous_revision: String,
    next_revision: String,
}

/// Where fetched packages are materialized. This is the *write* root: it never
/// resolves to the shared home store or to the toolchain's bundled store, so a
/// fetch cannot mutate either.
pub fn select_package_store_root(
    config: &FrontendConfig,
    workspace: &FrontendWorkspace,
) -> PathBuf {
    crate::roots::package_store_write_root(config, workspace)
}

/// Where fetched git revisions are checked out. An explicit or declared store
/// keeps everything; otherwise FOL_HOME's shared revision store, keyed by
/// repository and revision, so a revision is downloaded once for every
/// project. The project still gets its own copy under its alias.
pub(crate) fn select_git_store_root(
    config: &FrontendConfig,
    workspace: &FrontendWorkspace,
) -> PathBuf {
    let explicit_store = config.package_store_root_override.is_some()
        || workspace.package_store_root_override.is_some();
    if !explicit_store {
        if let Some(shared) = fol_package::home_git_store_root() {
            return shared;
        }
    }
    select_package_store_root(config, workspace).join(fol_package::GIT_STORE_DIR_NAME)
}

/// Replace `path` with `contents` so a reader sees the old file or the new
/// one, never a prefix: an interrupted plain write leaves a truncated
/// `fol.lock` that pins nothing.
pub(crate) fn write_file_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    let staging = path.with_extension(format!("tmp-{}", std::process::id()));
    std::fs::write(&staging, contents)?;
    std::fs::rename(&staging, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })
}

fn lockfile_path(workspace: &FrontendWorkspace) -> PathBuf {
    workspace.root.root.join("fol.lock")
}

fn should_skip_projection_dir(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|s| {
        matches!(
            s,
            ".git" | ".fol" | ".direnv" | "target" | "result" | "node_modules"
        ) || s.ends_with(".mod")
    })
}

#[cfg(unix)]
type DirVisitKey = (u64, u64);
#[cfg(not(unix))]
type DirVisitKey = PathBuf;

fn dir_visit_key(path: &Path) -> FrontendResult<DirVisitKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(FrontendError::from)?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::canonicalize(path).map_err(FrontendError::from)
    }
}

fn copy_package_projection(from: &Path, to: &Path) -> FrontendResult<()> {
    let canonical_root = std::fs::canonicalize(from).map_err(FrontendError::from)?;
    let mut visited = BTreeSet::new();
    copy_package_projection_inner(&canonical_root, &canonical_root, to, &mut visited)
}

fn copy_package_projection_inner(
    source_root: &Path,
    from: &Path,
    to: &Path,
    visited: &mut BTreeSet<DirVisitKey>,
) -> FrontendResult<()> {
    let visit_key = dir_visit_key(from)?;
    if !visited.insert(visit_key) {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "refusing to copy package tree '{}': directory cycle detected at '{}'",
                source_root.display(),
                from.display()
            ),
        ));
    }
    std::fs::create_dir_all(to).map_err(FrontendError::from)?;
    for entry in std::fs::read_dir(from).map_err(FrontendError::from)? {
        let entry = entry.map_err(FrontendError::from)?;
        let from_path = entry.path();
        let file_name = entry.file_name();
        let to_path = to.join(&file_name);
        let file_type = entry.file_type().map_err(FrontendError::from)?;
        if file_type.is_symlink() {
            let Ok(resolved) = std::fs::canonicalize(&from_path) else {
                continue;
            };
            if !resolved.starts_with(source_root) {
                return Err(FrontendError::new(
                    crate::FrontendErrorKind::InvalidInput,
                    format!(
                        "symlink '{}' escapes package root '{}'",
                        from_path.display(),
                        source_root.display()
                    ),
                ));
            }
            if resolved.is_dir() {
                if should_skip_projection_dir(&file_name) {
                    continue;
                }
                copy_package_projection_inner(source_root, &resolved, &to_path, visited)?;
            } else if resolved.is_file() {
                std::fs::copy(&resolved, &to_path).map_err(FrontendError::from)?;
            }
        } else if file_type.is_dir() {
            if should_skip_projection_dir(&file_name) {
                continue;
            }
            copy_package_projection_inner(source_root, &from_path, &to_path, visited)?;
        } else if file_type.is_file() {
            std::fs::copy(&from_path, &to_path).map_err(FrontendError::from)?;
        }
    }
    Ok(())
}

fn render_dependency_mode_summary(dependencies: &[ResolvedDependencyPackage]) -> Option<String> {
    if dependencies.is_empty() {
        return None;
    }
    let eager = dependencies
        .iter()
        .filter(|dep| dep.evaluation_mode == DependencyBuildEvaluationMode::Eager)
        .count();
    let lazy = dependencies
        .iter()
        .filter(|dep| dep.evaluation_mode == DependencyBuildEvaluationMode::Lazy)
        .count();
    let on_demand = dependencies
        .iter()
        .filter(|dep| dep.evaluation_mode == DependencyBuildEvaluationMode::OnDemand)
        .count();
    Some(format!(
        "dependency modes: eager={eager}, lazy={lazy}, on-demand={on_demand}"
    ))
}

/// Resolve a path for comparison even when it does not exist yet.
fn comparable_path(path: &Path) -> PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => match parent.canonicalize() {
            Ok(parent) => parent.join(name),
            Err(_) => path.to_path_buf(),
        },
        _ => path.to_path_buf(),
    }
}

/// Materialize a dependency into its alias slot in the package store.
///
/// The slot is cleared before the copy, so the source has to be somewhere else
/// entirely. When the store root is the directory that already holds the
/// source -- `--package-store-root <dir>` where the std lives at `<dir>/std`,
/// which is also the shipped toolchain's own layout -- clearing the slot
/// deletes the very tree being copied, and the command then fails complaining
/// that the source has no `build.fol`. Refusing here keeps a wrong flag a wrong
/// flag instead of a destroyed standard library.
fn remove_existing_store_slot(alias_root: &Path) -> FrontendResult<()> {
    let Ok(meta) = std::fs::symlink_metadata(alias_root) else {
        return Ok(());
    };
    if meta.file_type().is_symlink() || !meta.is_dir() {
        std::fs::remove_file(alias_root).map_err(FrontendError::from)?;
    } else {
        std::fs::remove_dir_all(alias_root).map_err(FrontendError::from)?;
    }
    Ok(())
}

fn project_dependency_into_store(alias_root: &Path, source_root: &Path) -> FrontendResult<()> {
    let target = comparable_path(alias_root);
    let source = comparable_path(source_root);

    if target == source {
        return Ok(());
    }
    if source.starts_with(&target) || target.starts_with(&source) {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "refusing to materialize '{}' into '{}': one path contains the other, \
                 so preparing the destination would delete the source",
                source_root.display(),
                alias_root.display()
            ),
        ));
    }

    remove_existing_store_slot(alias_root)?;
    copy_package_projection(source_root, alias_root)
}

fn link_local_dependency_into_store(alias_root: &Path, source_root: &Path) -> FrontendResult<()> {
    let canonical_source = std::fs::canonicalize(source_root).map_err(FrontendError::from)?;
    let target = comparable_path(alias_root);
    if target == canonical_source {
        return Ok(());
    }
    if canonical_source.starts_with(&target) || target.starts_with(&canonical_source) {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "refusing to link '{}' into '{}': one path contains the other",
                source_root.display(),
                alias_root.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        if std::fs::read_link(alias_root).ok().as_deref() == Some(canonical_source.as_path()) {
            return Ok(());
        }
        if let Some(parent) = alias_root.parent() {
            std::fs::create_dir_all(parent).map_err(FrontendError::from)?;
        }
        if alias_root
            .symlink_metadata()
            .is_ok_and(|slot| slot.is_dir())
        {
            remove_existing_store_slot(alias_root)?;
        }
        // The link gets a name of its own first, so that the slot changes in one
        // step for every other process.
        let mut own_name = alias_root.as_os_str().to_owned();
        own_name.push(format!(".{}", std::process::id()));
        let own_link = PathBuf::from(own_name);
        remove_existing_store_slot(&own_link)?;
        std::os::unix::fs::symlink(&canonical_source, &own_link).map_err(FrontendError::from)?;
        std::fs::rename(&own_link, alias_root).map_err(|error| {
            let _ = std::fs::remove_file(&own_link);
            FrontendError::from(error)
        })
    }
    #[cfg(not(unix))]
    {
        project_dependency_into_store(alias_root, &canonical_source)
    }
}

/// The error for a chosen standard library directory that has no library in it.
pub(crate) fn missing_std_root(path: &Path) -> FrontendError {
    let problem = if path.is_dir() {
        "holds no standard library: neither `build.fol` nor `std/build.fol` is in it"
    } else {
        "does not exist"
    };
    let message = format!("standard library directory '{}' {problem}", path.display());
    let diagnostic = fol_diagnostics::Diagnostic::error("R1001", message.clone()).with_note(
        "it is chosen by `--std-root`, by `FOL_STD_ROOT` or by `std_root` in `fol.work.yaml`",
    );
    FrontendError::new(crate::FrontendErrorKind::InvalidInput, message)
        .with_diagnostics(&[diagnostic])
}

fn enforce_local_confinement(
    confined: bool,
    redirected_by_root: bool,
    parent_id: &str,
    alias: &str,
    target: &str,
    canonical_parent: &Path,
    dep_root: &Path,
) -> FrontendResult<()> {
    if !confined || redirected_by_root {
        return Ok(());
    }
    if Path::new(target).is_absolute() {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "remote or store package '{}' cannot declare absolute local dependency '{}' -> '{}'",
                parent_id, alias, target
            ),
        ));
    }
    let canonical_dep = std::fs::canonicalize(dep_root).unwrap_or_else(|_| dep_root.to_path_buf());
    if !canonical_dep.starts_with(canonical_parent) {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "remote or store package '{}' local dependency '{}' escapes package root '{}'",
                parent_id,
                alias,
                canonical_parent.display()
            ),
        ));
    }
    Ok(())
}

pub(crate) fn sync_local_dependencies_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<()> {
    if config.package_store_root_override.is_some() {
        return Ok(());
    }
    if workspace.package_store_root_override.is_some() {
        let has_overrides = !config.locked_fetch
            && !crate::workspace::load_workspace_overrides(workspace)?.is_empty();
        if !has_overrides {
            return Ok(());
        }
    }
    struct LocalSyncQueueItem {
        root: PathBuf,
        origin_root: PathBuf,
        is_root: bool,
        confined: bool,
        active_follows: BTreeMap<String, String>,
    }

    let store_root = select_package_store_root(config, workspace);
    let root_overrides = collect_root_resolution_overrides(workspace, config)?;
    let mut queued: Vec<LocalSyncQueueItem> = workspace
        .members
        .iter()
        .map(|member| {
            let canonical =
                std::fs::canonicalize(&member.root).unwrap_or_else(|_| member.root.clone());
            LocalSyncQueueItem {
                root: canonical.clone(),
                origin_root: canonical,
                is_root: true,
                confined: false,
                active_follows: BTreeMap::new(),
            }
        })
        .collect();
    let mut seen = BTreeSet::new();
    let mut alias_owners: BTreeMap<String, AliasOwner> = BTreeMap::new();
    let mut internal_std_aliases: Vec<(String, String)> = Vec::new();

    while let Some(LocalSyncQueueItem {
        root,
        origin_root,
        is_root,
        confined,
        active_follows,
    }) = queued.pop()
    {
        let canonical = std::fs::canonicalize(&root).unwrap_or_else(|_| root.clone());
        let key = (
            canonical.to_string_lossy().to_string(),
            origin_root.to_string_lossy().to_string(),
            confined,
            active_follows.clone(),
        );
        if !seen.insert(key) {
            continue;
        }
        let build_path = canonical.join("build.fol");
        if !build_path.is_file() {
            continue;
        }
        let Ok(metadata) = fol_package::parse_package_metadata_from_build(&build_path) else {
            continue;
        };
        let parent_id = metadata.name.clone();
        for dep in metadata.dependencies {
            let (base_dir, effective, child_follows, redirected_by_root) =
                resolve_effective_dependency(
                    &root_overrides,
                    &origin_root,
                    &active_follows,
                    is_root,
                    &canonical,
                    &dep,
                )?;
            let was_overridden =
                dep.source_kind != effective.source_kind || dep.target != effective.target;
            match effective.source_kind {
                PackageDependencySourceKind::Local => {
                    let dep_root = absolute_dependency_root(&base_dir, &effective.target);
                    enforce_local_confinement(
                        confined,
                        redirected_by_root,
                        &parent_id,
                        &effective.alias,
                        &effective.target,
                        &canonical,
                        &dep_root,
                    )?;
                    if dep_root.join("build.fol").is_file() {
                        let label = dep_root.display().to_string();
                        project_scoped_store_alias(
                            &store_root,
                            &mut alias_owners,
                            &parent_id,
                            &effective.alias,
                            &dep_root,
                            &label,
                            ProjectionMode::Link,
                        )?;
                        queued.push(LocalSyncQueueItem {
                            root: dep_root,
                            origin_root: origin_root.clone(),
                            is_root: false,
                            confined: confined && !redirected_by_root,
                            active_follows: child_follows,
                        });
                    } else if was_overridden {
                        return Err(FrontendError::new(
                            crate::FrontendErrorKind::InvalidInput,
                            format!(
                                "overridden local dependency '{}' target '{}' is missing build.fol",
                                effective.alias,
                                dep_root.display()
                            ),
                        ));
                    }
                }
                PackageDependencySourceKind::Git => {
                    let scoped =
                        store_root.join(scoped_store_slot_name(&parent_id, &effective.alias));
                    let unscoped = store_root.join(&effective.alias);
                    let dep_slot = if scoped.join("build.fol").is_file() {
                        Some((scoped, true))
                    } else if unscoped.join("build.fol").is_file() {
                        Some((unscoped, false))
                    } else {
                        None
                    };
                    if let Some((dep_root, was_scoped)) = dep_slot {
                        let canonical_slot =
                            std::fs::canonicalize(&dep_root).unwrap_or_else(|_| dep_root.clone());
                        let label = canonical_slot.display().to_string();
                        match alias_owners.get_mut(&effective.alias) {
                            None => {
                                alias_owners.insert(
                                    effective.alias.clone(),
                                    AliasOwner {
                                        parents: vec![parent_id.clone()],
                                        parent_labels: vec![(parent_id.clone(), label)],
                                        target: canonical_slot,
                                        mode: ProjectionMode::Copy,
                                        collided: was_scoped,
                                    },
                                );
                            }
                            Some(owner) => {
                                if owner.target != canonical_slot {
                                    owner.collided = true;
                                }
                                if !owner.parents.iter().any(|p| p == &parent_id) {
                                    owner.parents.push(parent_id.clone());
                                    owner.parent_labels.push((parent_id.clone(), label));
                                }
                            }
                        }
                        queued.push(LocalSyncQueueItem {
                            root: dep_root,
                            origin_root: origin_root.clone(),
                            is_root: false,
                            confined: true,
                            active_follows: child_follows,
                        });
                    }
                }
                PackageDependencySourceKind::Internal if effective.target == "standard" => {
                    internal_std_aliases.push((parent_id.clone(), effective.alias));
                }
                _ => {}
            }
        }
    }

    for (alias, owner) in &alias_owners {
        if owner.collided {
            let unscoped = store_root.join(alias);
            remove_store_slot_if_safe(&unscoped, &[owner.target.as_path()])?;
        }
    }

    if internal_std_aliases.is_empty() {
        return Ok(());
    }
    if let Some(std_root) = crate::roots::std_root(config, workspace) {
        if !std_root.join("build.fol").is_file() {
            return Err(missing_std_root(&std_root));
        }
        // A slot that holds a fetched copy stays; a link follows the chosen root.
        for (_, alias) in internal_std_aliases {
            let slot = store_root.join(alias);
            if !std::fs::symlink_metadata(&slot).is_ok_and(|slot| slot.is_dir()) {
                link_local_dependency_into_store(&slot, &std_root)?;
            }
        }
    }
    Ok(())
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

fn scoped_lock_alias(parent_id: &str, alias: &str) -> String {
    format!("{parent_id}::{alias}")
}

#[derive(Clone, Copy)]
enum ProjectionMode {
    Link,
    Copy,
}

struct AliasOwner {
    parents: Vec<String>,
    parent_labels: Vec<(String, String)>,
    target: PathBuf,
    mode: ProjectionMode,
    collided: bool,
}

#[derive(Debug, Clone)]
struct EffectiveOverride {
    base_dir: PathBuf,
    source_kind: PackageDependencySourceKind,
    target: String,
    git_version: Option<fol_package::GitDependencyVersionSelector>,
    git_hash: Option<String>,
}

#[derive(Debug, Default)]
struct OverrideTable {
    by_exact: BTreeMap<String, EffectiveOverride>,
    by_git_identity: BTreeMap<String, EffectiveOverride>,
}

impl OverrideTable {
    fn insert(&mut self, match_target: &str, rule: EffectiveOverride) {
        let mut git_identities = BTreeSet::new();
        if let Ok(locator) = fol_package::parse_package_locator(match_target) {
            if let Some(identity) = locator.normalized_git_identity() {
                git_identities.insert(identity);
            }
        }
        let normalized = fol_package::normalize_git_repository_identity(match_target);
        if !normalized.is_empty() {
            git_identities.insert(normalized);
        }
        if !git_identities.is_empty() {
            self.by_exact.retain(|existing, _| {
                let existing_norm = fol_package::normalize_git_repository_identity(existing);
                existing != match_target && !git_identities.contains(&existing_norm)
            });
            for identity in git_identities {
                self.by_git_identity.insert(identity, rule.clone());
            }
        }
        self.by_exact.insert(match_target.to_string(), rule);
    }

    fn get(&self, dependency: &fol_package::PackageDependencyDecl) -> Option<&EffectiveOverride> {
        if dependency.source_kind == PackageDependencySourceKind::Git {
            if let Ok(locator) = fol_package::parse_package_locator(&dependency.target) {
                if let Some(identity) = locator.normalized_git_identity() {
                    if let Some(found) = self.by_git_identity.get(&identity) {
                        return Some(found);
                    }
                }
            }
            let normalized = fol_package::normalize_git_repository_identity(&dependency.target);
            if let Some(found) = self.by_git_identity.get(&normalized) {
                return Some(found);
            }
        }
        self.by_exact.get(&dependency.target)
    }
}

#[derive(Debug, Default)]
struct RootResolutionOverrides {
    workspace_overrides: OverrideTable,
    member_overrides: BTreeMap<PathBuf, OverrideTable>,
    root_deps_by_member: BTreeMap<(PathBuf, String), (PathBuf, fol_package::PackageDependencyDecl)>,
}

impl RootResolutionOverrides {
    fn match_override(
        &self,
        origin_root: &Path,
        dependency: &fol_package::PackageDependencyDecl,
    ) -> Option<&EffectiveOverride> {
        self.workspace_overrides.get(dependency).or_else(|| {
            self.member_overrides
                .get(origin_root)
                .and_then(|table| table.get(dependency))
        })
    }
}

fn collect_root_resolution_overrides(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<RootResolutionOverrides> {
    let mut collected = RootResolutionOverrides::default();
    for member in &workspace.members {
        let canonical = std::fs::canonicalize(&member.root).unwrap_or_else(|_| member.root.clone());
        let build_path = canonical.join("build.fol");
        if !build_path.is_file() {
            continue;
        }
        let metadata = match fol_package::parse_package_metadata_from_build(&build_path) {
            Ok(metadata) => metadata,
            Err(err) => {
                let declares_meta = std::fs::read_to_string(&build_path)
                    .is_ok_and(|src| src.contains(".meta(") || src.contains(".override_dep("));
                if declares_meta {
                    return Err(FrontendError::from(err));
                }
                continue;
            }
        };
        for dep in metadata.dependencies {
            collected.root_deps_by_member.insert(
                (canonical.clone(), dep.alias.clone()),
                (canonical.clone(), dep),
            );
        }
        if !metadata.overrides.is_empty() {
            let member_table = collected
                .member_overrides
                .entry(canonical.clone())
                .or_default();
            for ov in metadata.overrides {
                member_table.insert(
                    &ov.match_target,
                    EffectiveOverride {
                        base_dir: canonical.clone(),
                        source_kind: ov.source_kind,
                        target: ov.target,
                        git_version: ov.git_version,
                        git_hash: ov.git_hash,
                    },
                );
            }
        }
    }
    if !config.locked_fetch {
        let workspace_overrides = crate::workspace::load_workspace_overrides(workspace)?;
        for (match_target, local_path) in workspace_overrides {
            collected.workspace_overrides.insert(
                &match_target,
                EffectiveOverride {
                    base_dir: workspace.root.root.clone(),
                    source_kind: PackageDependencySourceKind::Local,
                    target: local_path.to_string_lossy().to_string(),
                    git_version: None,
                    git_hash: None,
                },
            );
        }
    }
    Ok(collected)
}

fn resolve_effective_dependency(
    overrides: &RootResolutionOverrides,
    origin_root: &Path,
    active_follows: &BTreeMap<String, String>,
    is_root: bool,
    package_root: &Path,
    dependency: &fol_package::PackageDependencyDecl,
) -> FrontendResult<(
    PathBuf,
    fol_package::PackageDependencyDecl,
    BTreeMap<String, String>,
    bool,
)> {
    let mut base_dir = package_root.to_path_buf();
    let mut effective = dependency.clone();
    let mut child_follows = if is_root {
        dependency.follows.clone()
    } else {
        active_follows.clone()
    };
    let mut redirected_by_root = false;

    if !is_root {
        if let Some(root_alias) = active_follows.get(&dependency.alias) {
            let Some((root_base, root_dep)) = overrides
                .root_deps_by_member
                .get(&(origin_root.to_path_buf(), root_alias.clone()))
            else {
                return Err(FrontendError::new(
                    crate::FrontendErrorKind::InvalidInput,
                    format!(
                        "follows target '{}' for dependency '{}' is not declared in root build.fol",
                        root_alias, dependency.alias
                    ),
                ));
            };
            base_dir = root_base.clone();
            effective.source_kind = root_dep.source_kind;
            effective.target = root_dep.target.clone();
            effective.git_version = root_dep.git_version.clone();
            effective.git_hash = root_dep.git_hash.clone();
            child_follows = root_dep.follows.clone();
            redirected_by_root = true;
        }
    }

    if let Some(ov) = overrides.match_override(origin_root, &effective) {
        base_dir = ov.base_dir.clone();
        effective.source_kind = ov.source_kind;
        effective.target = ov.target.clone();
        effective.git_version = ov.git_version.clone();
        effective.git_hash = ov.git_hash.clone();
        redirected_by_root = true;
    }

    Ok((base_dir, effective, child_follows, redirected_by_root))
}

fn materialize_into_store_slot(
    slot: &Path,
    source_root: &Path,
    mode: ProjectionMode,
) -> FrontendResult<()> {
    match mode {
        ProjectionMode::Link => link_local_dependency_into_store(slot, source_root),
        ProjectionMode::Copy => project_dependency_into_store(slot, source_root),
    }
}

fn remove_store_slot_if_safe(slot: &Path, protected: &[&Path]) -> FrontendResult<()> {
    if std::fs::symlink_metadata(slot).is_err() {
        return Ok(());
    }
    let slot_path = comparable_path(slot);
    for path in protected {
        let protected_path = comparable_path(path);
        if slot_path == protected_path
            || protected_path.starts_with(&slot_path)
            || slot_path.starts_with(&protected_path)
        {
            return Ok(());
        }
    }
    remove_existing_store_slot(slot)
}

fn project_scoped_store_alias(
    package_store_root: &Path,
    alias_owners: &mut BTreeMap<String, AliasOwner>,
    parent_id: &str,
    alias: &str,
    source_root: &Path,
    revision_label: &str,
    mode: ProjectionMode,
) -> FrontendResult<PathBuf> {
    let canonical_source = comparable_path(source_root);
    match alias_owners.get_mut(alias) {
        None => {
            let stale_scoped = package_store_root.join(scoped_store_slot_name(parent_id, alias));
            remove_store_slot_if_safe(&stale_scoped, &[canonical_source.as_path()])?;
            let slot = package_store_root.join(alias);
            materialize_into_store_slot(&slot, source_root, mode)?;
            alias_owners.insert(
                alias.to_string(),
                AliasOwner {
                    parents: vec![parent_id.to_string()],
                    parent_labels: vec![(parent_id.to_string(), revision_label.to_string())],
                    target: canonical_source,
                    mode,
                    collided: false,
                },
            );
            Ok(slot)
        }
        Some(owner) if owner.target == canonical_source => {
            if !owner
                .parent_labels
                .iter()
                .any(|(parent, rev)| parent == parent_id && rev == revision_label)
            {
                owner
                    .parent_labels
                    .push((parent_id.to_string(), revision_label.to_string()));
            }
            if owner.collided {
                let scoped = package_store_root.join(scoped_store_slot_name(parent_id, alias));
                materialize_into_store_slot(&scoped, source_root, mode)?;
                Ok(scoped)
            } else {
                let stale_scoped =
                    package_store_root.join(scoped_store_slot_name(parent_id, alias));
                remove_store_slot_if_safe(&stale_scoped, &[canonical_source.as_path()])?;
                if !owner.parents.iter().any(|existing| existing == parent_id) {
                    owner.parents.push(parent_id.to_string());
                }
                Ok(package_store_root.join(alias))
            }
        }
        Some(owner) => {
            if !owner
                .parent_labels
                .iter()
                .any(|(parent, rev)| parent == parent_id && rev == revision_label)
            {
                owner
                    .parent_labels
                    .push((parent_id.to_string(), revision_label.to_string()));
            }
            if !owner.collided {
                for prev_parent in &owner.parents {
                    let prev_scoped =
                        package_store_root.join(scoped_store_slot_name(prev_parent, alias));
                    materialize_into_store_slot(&prev_scoped, &owner.target, owner.mode)?;
                }
                owner.collided = true;
            }
            let scoped = package_store_root.join(scoped_store_slot_name(parent_id, alias));
            materialize_into_store_slot(&scoped, source_root, mode)?;
            Ok(scoped)
        }
    }
}

fn dependency_git_locator(
    dependency: &fol_package::PackageDependencyDecl,
) -> FrontendResult<fol_package::PackageLocator> {
    let base =
        fol_package::parse_package_locator(&dependency.target).map_err(FrontendError::from)?;
    let Some(mut git) = base.git.clone() else {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "git dependency '{}' must use a git repository target, got '{}'",
                dependency.alias, dependency.target
            ),
        ));
    };
    git.selector = match &dependency.git_version {
        Some(fol_package::GitDependencyVersionSelector::Branch(value)) => {
            fol_package::PackageGitSelector {
                branch: Some(value.clone()),
                tag: None,
                rev: None,
                semver: None,
                hash: dependency.git_hash.clone(),
            }
        }
        Some(fol_package::GitDependencyVersionSelector::Tag(value)) => {
            fol_package::PackageGitSelector {
                branch: None,
                tag: Some(value.clone()),
                rev: None,
                semver: None,
                hash: dependency.git_hash.clone(),
            }
        }
        Some(fol_package::GitDependencyVersionSelector::Commit(value)) => {
            fol_package::PackageGitSelector {
                branch: None,
                tag: None,
                rev: Some(value.clone()),
                semver: None,
                hash: dependency.git_hash.clone(),
            }
        }
        Some(fol_package::GitDependencyVersionSelector::Semver(value)) => {
            fol_package::PackageGitSelector {
                branch: None,
                tag: None,
                rev: None,
                semver: Some(value.clone()),
                hash: dependency.git_hash.clone(),
            }
        }
        None => fol_package::PackageGitSelector {
            branch: None,
            tag: None,
            rev: None,
            semver: None,
            hash: dependency.git_hash.clone(),
        },
    };
    Ok(fol_package::PackageLocator::git(
        dependency.git_locator_string(),
        git.transport,
        git.repository,
        git.selector,
    ))
}

pub fn prepare_workspace_packages(
    workspace: &FrontendWorkspace,
) -> FrontendResult<FrontendPackagePreparation> {
    prepare_workspace_packages_with_config(workspace, &FrontendConfig::default())
}

pub fn prepare_workspace_packages_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendPackagePreparation> {
    let package_config = fol_package::PackageConfig {
        std_root: crate::roots::std_root(config, workspace)
            .as_ref()
            .map(|path| path.to_string_lossy().to_string()),
        package_store_root: config
            .package_store_root_override
            .as_ref()
            .or(workspace.package_store_root_override.as_ref())
            .map(|path| path.to_string_lossy().to_string()),
        package_cache_root: Some(workspace.cache_root.to_string_lossy().to_string()),
        package_git_cache_root: Some(workspace.git_cache_root.to_string_lossy().to_string()),
    };

    let packages = workspace
        .members
        .iter()
        .map(|member| {
            let build_path = member.root.join("build.fol");
            let metadata = fol_package::parse_package_metadata_from_build(&build_path)
                .map_err(FrontendError::from)?;
            fol_package::parse_package_build(&build_path).map_err(FrontendError::from)?;

            Ok(FrontendPreparedPackage {
                root: member.root.clone(),
                name: metadata.name,
                version: metadata.version,
            })
        })
        .collect::<FrontendResult<Vec<_>>>()?;

    Ok(FrontendPackagePreparation {
        package_config,
        packages,
    })
}

/// What the summary of a fetch says about a lockfile it cannot read and
/// therefore replaces.
fn damaged_lockfile_summary(path: &Path) -> String {
    if !path.is_file() {
        return String::new();
    }
    match fol_package::read_package_lockfile(path) {
        Ok(_) => String::new(),
        Err(error) => format!(
            "; replaced the damaged lockfile '{}' (line {}: {}), its pinned revisions are lost",
            path.display(),
            error.origin().map_or(1, |origin| origin.line),
            error.message()
        ),
    }
}

fn write_package_lockfile(
    path: &Path,
    lockfile: &fol_package::PackageLockfile,
) -> FrontendResult<()> {
    let rendered =
        fol_package::try_render_package_lockfile(lockfile).map_err(FrontendError::from)?;
    write_file_atomically(path, &rendered).map_err(|error| {
        FrontendError::new(
            crate::FrontendErrorKind::CommandFailed,
            format!("failed to write lockfile '{}': {}", path.display(), error),
        )
    })
}

pub fn fetch_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let progress = crate::progress::BuildProgress::start(config.output.mode, 2, "packages");
    progress.set_stage(
        crate::progress::StageKind::Fetch,
        "dependencies",
        None,
        true,
    );
    let resolution = resolve_workspace_fetch(workspace, config)
        .map_err(|error| with_fetch_guidance(error, config))?;
    progress.set_stage(crate::progress::StageKind::Install, "fol.lock", None, true);
    let mut replaced_lockfile = String::new();
    if !config.locked_fetch {
        replaced_lockfile = damaged_lockfile_summary(&resolution.lockfile_path);
        write_package_lockfile(&resolution.lockfile_path, &resolution.lockfile)?;
    }
    let stale_pruned = prune_stale_git_materializations(workspace, config, &resolution.lockfile)?;
    let timing = progress.finish();

    let mut result = FrontendCommandResult::new(
        "fetch",
        format!(
            "prepared {} workspace package(s) and resolved {} package root(s) into {}{}{}{}{}{}{replaced_lockfile}",
            resolution.preparation.packages.len(),
            resolution.resolved_packages.len(),
            resolution.package_store_root.display(),
            if resolution.repaired_materializations > 0 {
                format!(
                    "; repaired {} missing pinned materialization(s)",
                    resolution.repaired_materializations
                )
            } else {
                String::new()
            },
            if stale_pruned > 0 {
                format!("; pruned {} stale git materialization(s)", stale_pruned)
            } else {
                String::new()
            },
            resolution
                .resolved_dependencies
                .is_empty()
                .then(String::new)
                .unwrap_or_else(|| {
                    render_dependency_mode_summary(&resolution.resolved_dependencies)
                        .map(|summary| format!("; {summary}"))
                        .unwrap_or_default()
                }),
            if resolution.collision_warnings.is_empty() {
                String::new()
            } else {
                format!(
                    "; warning: dependency split ({})",
                    resolution.collision_warnings.join("; ")
                )
            },
            if resolution.transitive_warnings.is_empty() {
                String::new()
            } else {
                format!(
                    "; warning: {}",
                    resolution.transitive_warnings.join("; ")
                )
            }
        ),
    )
    .with_timing(timing);
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::PackageRoot,
        "package-store-root",
        Some(resolution.package_store_root),
    ));
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::PackageRoot,
        "package-cache-root",
        Some(workspace.cache_root.clone()),
    ));
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::CacheRoot,
        "git-cache-root",
        Some(workspace.git_cache_root.clone()),
    ));
    result.artifacts.push(FrontendArtifactSummary::new(
        FrontendArtifactKind::PackageRoot,
        "lockfile",
        Some(resolution.lockfile_path),
    ));
    for package in &resolution.resolved_packages {
        result.artifacts.push(FrontendArtifactSummary::new(
            FrontendArtifactKind::PackageRoot,
            package.name.clone(),
            Some(package.root.clone()),
        ));
    }
    for package in resolution.resolved_dependencies {
        result.artifacts.push(FrontendArtifactSummary::new(
            FrontendArtifactKind::PackageRoot,
            format!(
                "{}:{}:{}",
                package.alias,
                match package.source_kind {
                    PackageDependencySourceKind::Local => "loc",
                    PackageDependencySourceKind::PackageStore => "pkg",
                    PackageDependencySourceKind::Git => "git",
                    PackageDependencySourceKind::Internal => "internal",
                },
                package.evaluation_mode.as_str()
            ),
            Some(package.root),
        ));
    }
    Ok(result)
}

pub fn fetch_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    fetch_workspace_with_config(workspace, &FrontendConfig::default())
}

pub fn update_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let previous_lockfile = if lockfile_path(workspace).is_file() {
        Some(load_existing_lockfile(workspace)?)
    } else {
        None
    };
    let mut update_config = config.clone();
    update_config.refresh_fetch = true;
    update_config.locked_fetch = false;
    let mut result = fetch_workspace_with_config(workspace, &update_config)?;
    result.command = "update".to_string();
    let revision_changes = if let Some(previous) = previous_lockfile.as_ref() {
        let next = load_existing_lockfile(workspace)?;
        diff_lockfile_revisions(previous, &next)?
    } else {
        Vec::new()
    };
    result.summary = render_update_summary(&result.summary, &revision_changes);
    Ok(result)
}

pub fn update_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    update_workspace_with_config(workspace, &FrontendConfig::default())
}

struct MvsResolvedGraph {
    semver_selections: BTreeMap<
        (String, fol_package::SemverCompatBucket),
        (String, fol_package::SemverVersion, String),
    >,
    pinned_non_semver: BTreeMap<String, String>,
}

impl MvsResolvedGraph {
    fn select_for_req(
        &self,
        repo_id: &str,
        req: fol_package::SemverReq,
    ) -> Option<(String, String)> {
        match req {
            fol_package::SemverReq::Gte(_) => self
                .semver_selections
                .iter()
                .filter(|((id, _), (_, ver, _))| id == repo_id && req.matches(*ver))
                .min_by_key(|(_, (_, ver, _))| *ver)
                .map(|(_, (tag, _, sha))| (tag.clone(), sha.clone())),
            other => self
                .semver_selections
                .get(&(repo_id.to_string(), other.compat_bucket()))
                .map(|(tag, _, sha)| (tag.clone(), sha.clone())),
        }
    }
}

struct MvsFetchContext<'a> {
    root_overrides: &'a RootResolutionOverrides,
    package_store_root: &'a Path,
    git_session: &'a fol_package::PackageGitSourceSession,
    package_session: &'a mut fol_package::PackageSession,
    fetch_options: fol_package::PackageGitFetchOptions,
    repo_tags_cache: BTreeMap<String, (PathBuf, Vec<String>)>,
    resolved_non_semver: BTreeMap<String, (String, PathBuf)>,
    selected: BTreeMap<
        (String, fol_package::SemverCompatBucket),
        (String, fol_package::SemverVersion, String),
    >,
    iter_constraints: BTreeMap<String, BTreeSet<fol_package::SemverReq>>,
    active_stack: Vec<PathBuf>,
    visited: BTreeSet<(PathBuf, PathBuf, bool, BTreeMap<String, String>)>,
}

impl MvsFetchContext<'_> {
    fn offline_options(&self) -> fol_package::PackageGitFetchOptions {
        fol_package::PackageGitFetchOptions {
            offline: true,
            refresh: false,
        }
    }

    fn ensure_repo_cache_and_tags(
        &mut self,
        repo_id: &str,
        locator: &fol_package::PackageLocator,
    ) -> FrontendResult<(PathBuf, Vec<String>)> {
        if let Some(cached) = self.repo_tags_cache.get(repo_id) {
            return Ok(cached.clone());
        }
        let cache_root = self
            .git_session
            .sync_source_cache_with_options(locator, self.fetch_options)
            .map_err(FrontendError::from)?;
        let tags = self
            .git_session
            .list_tags(locator, &cache_root)
            .map_err(FrontendError::from)?;
        self.repo_tags_cache
            .insert(repo_id.to_string(), (cache_root.clone(), tags.clone()));
        Ok((cache_root, tags))
    }

    fn visit(
        &mut self,
        root: &Path,
        origin_root: &Path,
        is_root: bool,
        confined: bool,
        active_follows: &BTreeMap<String, String>,
    ) -> FrontendResult<()> {
        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if self
            .active_stack
            .iter()
            .any(|active| active == &canonical_root)
        {
            let chain = self
                .active_stack
                .iter()
                .chain(std::iter::once(&canonical_root))
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(FrontendError::new(
                crate::FrontendErrorKind::InvalidInput,
                format!("dependency cycle detected while resolving packages: {chain}"),
            ));
        }
        if !self.visited.insert((
            canonical_root.clone(),
            origin_root.to_path_buf(),
            confined,
            active_follows.clone(),
        )) {
            return Ok(());
        }
        let build_path = canonical_root.join("build.fol");
        if !build_path.is_file() {
            return Ok(());
        }
        let metadata = fol_package::parse_package_metadata_from_build(&build_path)
            .map_err(FrontendError::from)?;
        let parent_id = metadata.name.clone();
        self.active_stack.push(canonical_root.clone());

        for dependency in metadata.dependencies {
            let (base_dir, effective, child_follows, redirected_by_root) =
                resolve_effective_dependency(
                    self.root_overrides,
                    origin_root,
                    active_follows,
                    is_root,
                    &canonical_root,
                    &dependency,
                )?;
            match effective.source_kind {
                PackageDependencySourceKind::Local => {
                    let dep_root = absolute_dependency_root(&base_dir, &effective.target);
                    enforce_local_confinement(
                        confined,
                        redirected_by_root,
                        &parent_id,
                        &effective.alias,
                        &effective.target,
                        &canonical_root,
                        &dep_root,
                    )?;
                    if dep_root.join("build.fol").is_file() {
                        self.visit(
                            &dep_root,
                            origin_root,
                            false,
                            confined && !redirected_by_root,
                            &child_follows,
                        )?;
                    }
                }
                PackageDependencySourceKind::PackageStore => {
                    if let Ok(locator) = fol_package::parse_package_locator(&effective.target) {
                        if let Ok(loaded) = self.package_session.load_package_from_store(
                            self.package_store_root,
                            &locator_use_path_segments(&locator),
                        ) {
                            let dep_root = PathBuf::from(loaded.identity.canonical_root);
                            self.visit(&dep_root, origin_root, false, true, &child_follows)?;
                        }
                    }
                }
                PackageDependencySourceKind::Git => {
                    let locator = dependency_git_locator(&effective)?;
                    let repo_id = locator
                        .normalized_git_identity()
                        .unwrap_or_else(|| locator.raw.clone());
                    if let Some(fol_package::GitDependencyVersionSelector::Semver(req_raw)) =
                        &effective.git_version
                    {
                        let req = fol_package::SemverReq::parse(req_raw).ok_or_else(|| {
                            FrontendError::new(
                                crate::FrontendErrorKind::InvalidInput,
                                format!(
                                    "git dependency '{}' has invalid semver requirement '{}'",
                                    effective.alias, req_raw
                                ),
                            )
                        })?;
                        self.iter_constraints
                            .entry(repo_id.clone())
                            .or_default()
                            .insert(req);
                        let (cache_root, tags) =
                            self.ensure_repo_cache_and_tags(&repo_id, &locator)?;
                        let existing_sha = match req {
                            fol_package::SemverReq::Gte(_) => self
                                .selected
                                .iter()
                                .filter(|((id, _), (_, ver, _))| {
                                    id == &repo_id && req.matches(*ver)
                                })
                                .min_by_key(|(_, (_, ver, _))| *ver)
                                .map(|(_, (_, _, sha))| sha.clone()),
                            other => self
                                .selected
                                .get(&(repo_id.clone(), other.compat_bucket()))
                                .map(|(_, _, sha)| sha.clone()),
                        };
                        let sha = if let Some(existing_sha) = existing_sha {
                            existing_sha
                        } else {
                            let Some((tag, _)) = fol_package::select_mvs_tag(&[req], &tags) else {
                                self.active_stack.pop();
                                return Err(FrontendError::new(
                                    crate::FrontendErrorKind::InvalidInput,
                                    format!(
                                        "git dependency '{}' ({}) has no tag satisfying semver constraints {:?}",
                                        effective.alias,
                                        repo_id,
                                        vec![req]
                                    ),
                                ));
                            };
                            self.git_session
                                .resolve_tag_revision(&locator, &cache_root, &tag)
                                .map_err(FrontendError::from)?
                        };
                        let materialization = self
                            .git_session
                            .materialize_revision_with_options(
                                &locator,
                                &sha,
                                self.offline_options(),
                            )
                            .map_err(FrontendError::from)?;
                        self.visit(
                            &materialization.store_root,
                            origin_root,
                            false,
                            true,
                            &child_follows,
                        )?;
                    } else {
                        let dep_key = effective.git_locator_string();
                        let store_root = if let Some((_, cached_store)) =
                            self.resolved_non_semver.get(&dep_key)
                        {
                            cached_store.clone()
                        } else {
                            let (cache_root, _) =
                                self.ensure_repo_cache_and_tags(&repo_id, &locator)?;
                            let sha = self
                                .git_session
                                .resolve_revision(&locator, &cache_root)
                                .map_err(FrontendError::from)?;
                            let materialization = self
                                .git_session
                                .materialize_revision_with_options(
                                    &locator,
                                    &sha,
                                    self.offline_options(),
                                )
                                .map_err(FrontendError::from)?;
                            self.resolved_non_semver
                                .insert(dep_key, (sha, materialization.store_root.clone()));
                            materialization.store_root
                        };
                        self.visit(&store_root, origin_root, false, true, &child_follows)?;
                    }
                }
                PackageDependencySourceKind::Internal => {}
            }
        }

        self.active_stack.pop();
        Ok(())
    }
}

fn resolve_mvs_selections(
    preparation: &FrontendPackagePreparation,
    root_overrides: &RootResolutionOverrides,
    package_store_root: &Path,
    git_session: &fol_package::PackageGitSourceSession,
    package_session: &mut fol_package::PackageSession,
    fetch_options: fol_package::PackageGitFetchOptions,
) -> FrontendResult<MvsResolvedGraph> {
    let mut ctx = MvsFetchContext {
        root_overrides,
        package_store_root,
        git_session,
        package_session,
        fetch_options,
        repo_tags_cache: BTreeMap::new(),
        resolved_non_semver: BTreeMap::new(),
        selected: BTreeMap::new(),
        iter_constraints: BTreeMap::new(),
        active_stack: Vec::new(),
        visited: BTreeSet::new(),
    };

    for _ in 0..64 {
        ctx.iter_constraints.clear();
        ctx.active_stack.clear();
        ctx.visited.clear();

        for package in &preparation.packages {
            let canonical =
                std::fs::canonicalize(&package.root).unwrap_or_else(|_| package.root.clone());
            ctx.visit(&canonical, &canonical, true, false, &BTreeMap::new())?;
        }

        let mut next_selected = BTreeMap::new();
        for (repo_id, req_set) in &ctx.iter_constraints {
            let constraints: Vec<fol_package::SemverReq> = req_set.iter().copied().collect();
            let Some((cache_root, tags)) = ctx.repo_tags_cache.get(repo_id) else {
                continue;
            };
            let buckets = fol_package::resolve_repo_mvs_buckets(repo_id, &constraints, tags)
                .map_err(FrontendError::from)?;
            let locator = fol_package::PackageLocator::git(
                repo_id.clone(),
                fol_package::PackageGitTransport::Git,
                repo_id.clone(),
                fol_package::PackageGitSelector::default(),
            );
            for (bucket, (tag, version)) in buckets {
                let sha = ctx
                    .git_session
                    .resolve_tag_revision(&locator, cache_root, &tag)
                    .map_err(FrontendError::from)?;
                next_selected.insert((repo_id.clone(), bucket), (tag, version, sha));
            }
        }

        if next_selected == ctx.selected {
            let pinned_non_semver = ctx
                .resolved_non_semver
                .into_iter()
                .map(|(key, (sha, _))| (key, sha))
                .collect();
            return Ok(MvsResolvedGraph {
                semver_selections: ctx.selected,
                pinned_non_semver,
            });
        }
        ctx.selected = next_selected;
    }

    Err(FrontendError::new(
        crate::FrontendErrorKind::InvalidInput,
        "MVS dependency resolution did not converge within 64 iterations",
    ))
}

struct ProjectionPass<'a> {
    workspace: &'a FrontendWorkspace,
    config: &'a FrontendConfig,
    package_store_root: &'a Path,
    git_session: &'a fol_package::PackageGitSourceSession,
    package_session: &'a mut fol_package::PackageSession,
    root_overrides: &'a RootResolutionOverrides,
    existing_lockfile: Option<&'a fol_package::PackageLockfile>,
    mvs_graph: &'a MvsResolvedGraph,
    fetch_options: fol_package::PackageGitFetchOptions,
    active_stack: Vec<PathBuf>,
    seen_visits: BTreeSet<(String, PathBuf, bool, BTreeMap<String, String>)>,
    seen_resolved_packages: BTreeSet<String>,
    resolved_packages: Vec<ResolvedDependencyPackage>,
    resolved_dependencies: Vec<ResolvedDependencyPackage>,
    raw_git_lock_entries: Vec<(String, String, fol_package::PackageLockEntry)>,
    seen_lock_keys: BTreeSet<(String, String, String, String)>,
    alias_owners: BTreeMap<String, AliasOwner>,
    seen_git_lock_pairs: BTreeSet<(String, String)>,
    repaired_materializations: usize,
    transitive_warnings: BTreeSet<String>,
}

impl ProjectionPass<'_> {
    fn visit(
        &mut self,
        root: &Path,
        origin_root: &Path,
        is_root: bool,
        confined: bool,
        active_follows: &BTreeMap<String, String>,
    ) -> FrontendResult<()> {
        let canonical_root = std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
        if self
            .active_stack
            .iter()
            .any(|active| active == &canonical_root)
        {
            let chain = self
                .active_stack
                .iter()
                .chain(std::iter::once(&canonical_root))
                .map(|path| path.display().to_string())
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(FrontendError::new(
                crate::FrontendErrorKind::InvalidInput,
                format!("dependency cycle detected while resolving packages: {chain}"),
            ));
        }
        let canonical_key = canonical_root.to_string_lossy().to_string();
        if !self.seen_visits.insert((
            canonical_key.clone(),
            origin_root.to_path_buf(),
            confined,
            active_follows.clone(),
        )) {
            return Ok(());
        }

        let build_path = canonical_root.join("build.fol");
        let metadata = fol_package::parse_package_metadata_from_build(&build_path)
            .map_err(FrontendError::from)?;
        fol_package::parse_package_build(&build_path).map_err(FrontendError::from)?;
        let parent_id = metadata.name.clone();

        if !is_root && !metadata.overrides.is_empty() {
            self.transitive_warnings.insert(format!(
                "ignored {} override_dep declaration(s) in transitive dependency '{}'",
                metadata.overrides.len(),
                metadata.name
            ));
        }

        if self.seen_resolved_packages.insert(canonical_key) {
            self.resolved_packages.push(ResolvedDependencyPackage {
                alias: metadata.name.clone(),
                root: canonical_root.clone(),
                name: metadata.name.clone(),
                version: metadata.version.clone(),
                source_kind: PackageDependencySourceKind::Local,
                evaluation_mode: DependencyBuildEvaluationMode::Eager,
            });
        }

        self.active_stack.push(canonical_root.clone());

        for dependency in metadata.dependencies {
            if !is_root && !dependency.follows.is_empty() {
                self.transitive_warnings.insert(format!(
                    "ignored follows on '{}' in transitive dependency '{}'",
                    dependency.alias, metadata.name
                ));
            }
            let (base_dir, effective, child_follows, redirected_by_root) =
                resolve_effective_dependency(
                    self.root_overrides,
                    origin_root,
                    active_follows,
                    is_root,
                    &canonical_root,
                    &dependency,
                )?;
            match effective.source_kind {
                fol_package::PackageDependencySourceKind::Local => {
                    let dependency_root = absolute_dependency_root(&base_dir, &effective.target);
                    enforce_local_confinement(
                        confined,
                        redirected_by_root,
                        &parent_id,
                        &effective.alias,
                        &effective.target,
                        &canonical_root,
                        &dependency_root,
                    )?;
                    let dependency_build = dependency_root.join("build.fol");
                    fol_package::parse_package_metadata_from_build(&dependency_build)
                        .map_err(FrontendError::from)?;
                    fol_package::parse_package_build(&dependency_build)
                        .map_err(FrontendError::from)?;
                    let label = dependency_root.display().to_string();
                    project_scoped_store_alias(
                        self.package_store_root,
                        &mut self.alias_owners,
                        &parent_id,
                        &effective.alias,
                        &dependency_root,
                        &label,
                        ProjectionMode::Link,
                    )?;
                    self.resolved_dependencies.push(ResolvedDependencyPackage {
                        alias: effective.alias.clone(),
                        root: dependency_root.clone(),
                        name: effective.alias.clone(),
                        version: String::new(),
                        source_kind: PackageDependencySourceKind::Local,
                        evaluation_mode: effective.evaluation_mode,
                    });
                    self.visit(
                        &dependency_root,
                        origin_root,
                        false,
                        confined && !redirected_by_root,
                        &child_follows,
                    )?;
                }
                fol_package::PackageDependencySourceKind::PackageStore => {
                    let locator = fol_package::parse_package_locator(&effective.target)
                        .map_err(FrontendError::from)?;
                    let loaded = self
                        .package_session
                        .load_package_from_store(
                            self.package_store_root,
                            &locator_use_path_segments(&locator),
                        )
                        .map_err(FrontendError::from)?;
                    let dep_root = PathBuf::from(loaded.identity.canonical_root.clone());
                    self.resolved_dependencies.push(ResolvedDependencyPackage {
                        alias: effective.alias.clone(),
                        root: dep_root.clone(),
                        name: loaded.identity.display_name.clone(),
                        version: String::new(),
                        source_kind: PackageDependencySourceKind::PackageStore,
                        evaluation_mode: effective.evaluation_mode,
                    });
                    self.visit(&dep_root, origin_root, false, true, &child_follows)?;
                }
                fol_package::PackageDependencySourceKind::Git => {
                    let locator = dependency_git_locator(&effective)?;
                    let scoped_alias = scoped_lock_alias(&parent_id, &effective.alias);
                    let dep_locator = effective.git_locator_string();
                    let (materialization, selected_tag) = if let Some(lockfile) =
                        self.existing_lockfile
                    {
                        let entry = lockfile
                            .entries
                            .iter()
                            .find(|entry| {
                                entry.alias == scoped_alias && entry.locator == dep_locator
                            })
                            .or_else(|| {
                                lockfile
                                    .entries
                                    .iter()
                                    .find(|entry| entry.alias == scoped_alias)
                            })
                            .or_else(|| {
                                lockfile.entries.iter().find(|entry| {
                                    entry.alias == effective.alias && entry.locator == dep_locator
                                })
                            })
                            .or_else(|| {
                                lockfile
                                    .entries
                                    .iter()
                                    .find(|entry| entry.alias == effective.alias)
                            })
                            .ok_or_else(|| {
                                lock_mismatch_error(format!(
                                    "missing git dependency '{}' in fol.lock",
                                    effective.alias
                                ))
                            })?;
                        if entry.locator != dep_locator {
                            return Err(lock_mismatch_error(format!(
                                "git dependency '{}' points to '{}' in build.fol metadata but '{}' in fol.lock",
                                effective.alias, dep_locator, entry.locator
                            )));
                        }
                        self.seen_git_lock_pairs
                            .insert((entry.alias.clone(), entry.locator.clone()));
                        let expected_store_root = fol_package::git_store_path(
                            self.git_session.store_base_root(),
                            &locator,
                            &entry.selected_revision,
                        );
                        let was_missing = !expected_store_root.is_dir();
                        let mat = self
                            .git_session
                            .materialize_revision_with_options(
                                &locator,
                                &entry.selected_revision,
                                self.fetch_options,
                            )
                            .map_err(FrontendError::from)
                            .inspect(|_| {
                                if was_missing {
                                    self.repaired_materializations += 1;
                                }
                            })?;
                        (mat, entry.selected_tag.clone())
                    } else if let Some(fol_package::GitDependencyVersionSelector::Semver(req_raw)) =
                        &effective.git_version
                    {
                        let req = fol_package::SemverReq::parse(req_raw).ok_or_else(|| {
                            FrontendError::new(
                                crate::FrontendErrorKind::InvalidInput,
                                format!(
                                    "git dependency '{}' has invalid semver requirement '{}'",
                                    effective.alias, req_raw
                                ),
                            )
                        })?;
                        let repo_id = locator
                            .normalized_git_identity()
                            .unwrap_or_else(|| locator.raw.clone());
                        let (tag, sha) =
                            self.mvs_graph
                                .select_for_req(&repo_id, req)
                                .ok_or_else(|| {
                                    FrontendError::new(
                                        crate::FrontendErrorKind::InvalidInput,
                                        format!(
                                        "git dependency '{}' ({}) has no MVS selection for '{}'",
                                        effective.alias, repo_id, req_raw
                                    ),
                                    )
                                })?;
                        let offline = fol_package::PackageGitFetchOptions {
                            offline: true,
                            refresh: false,
                        };
                        let mat = self
                            .git_session
                            .materialize_revision_with_options(&locator, &sha, offline)
                            .map_err(FrontendError::from)?;
                        (mat, Some(tag))
                    } else {
                        let mat = if let Some(pinned_sha) =
                            self.mvs_graph.pinned_non_semver.get(&dep_locator)
                        {
                            let offline = fol_package::PackageGitFetchOptions {
                                offline: true,
                                refresh: false,
                            };
                            self.git_session
                                .materialize_revision_with_options(&locator, pinned_sha, offline)
                                .map_err(FrontendError::from)?
                        } else {
                            self.git_session
                                .materialize_selected_revision_with_options(
                                    &locator,
                                    self.fetch_options,
                                )
                                .map_err(FrontendError::from)?
                        };
                        let tag = match &effective.git_version {
                            Some(fol_package::GitDependencyVersionSelector::Tag(tag)) => {
                                Some(tag.clone())
                            }
                            _ => None,
                        };
                        (mat, tag)
                    };
                    let revision_label = selected_tag.clone().unwrap_or_else(|| {
                        materialization.selected_revision.chars().take(12).collect()
                    });
                    project_scoped_store_alias(
                        self.package_store_root,
                        &mut self.alias_owners,
                        &parent_id,
                        &effective.alias,
                        &materialization.store_root,
                        &revision_label,
                        ProjectionMode::Copy,
                    )?;
                    let loaded = self
                        .package_session
                        .load_materialized_package(&materialization.store_root)
                        .map_err(FrontendError::from)?;
                    let dep_root = PathBuf::from(loaded.identity.canonical_root.clone());
                    self.resolved_dependencies.push(ResolvedDependencyPackage {
                        alias: effective.alias.clone(),
                        root: dep_root.clone(),
                        name: loaded.identity.display_name.clone(),
                        version: String::new(),
                        source_kind: PackageDependencySourceKind::Git,
                        evaluation_mode: effective.evaluation_mode,
                    });
                    self.visit(&dep_root, origin_root, false, true, &child_follows)?;

                    let lock_key = (
                        parent_id.clone(),
                        effective.alias.clone(),
                        locator
                            .normalized_git_identity()
                            .unwrap_or_else(|| locator.raw.clone()),
                        materialization.selected_revision.clone(),
                    );
                    if self.seen_lock_keys.insert(lock_key) {
                        self.raw_git_lock_entries.push((
                            parent_id.clone(),
                            effective.alias.clone(),
                            fol_package::PackageLockEntry {
                                alias: effective.alias.clone(),
                                source_kind: fol_package::PackageDependencySourceKind::Git,
                                locator: dep_locator,
                                selected_revision: materialization.selected_revision.clone(),
                                selected_tag,
                                materialized_root: String::new(),
                            },
                        ));
                    }
                }
                fol_package::PackageDependencySourceKind::Internal => {
                    if effective.target != "standard" {
                        return Err(FrontendError::new(
                            crate::FrontendErrorKind::InvalidInput,
                            format!(
                                "internal dependency '{}' must use target 'standard' (got '{}')",
                                effective.alias, effective.target
                            ),
                        ));
                    }
                    let std_root =
                        crate::roots::std_root(self.config, self.workspace).ok_or_else(|| {
                            FrontendError::new(
                                crate::FrontendErrorKind::InvalidInput,
                                format!(
                                    "internal dependency '{}' requires bundled std or an explicit --std-root <DIR> override",
                                    effective.alias
                                ),
                            )
                        })?;
                    let alias_root = project_scoped_store_alias(
                        self.package_store_root,
                        &mut self.alias_owners,
                        &parent_id,
                        &effective.alias,
                        &std_root,
                        "standard",
                        ProjectionMode::Copy,
                    )?;
                    let loaded = self
                        .package_session
                        .load_materialized_package(&alias_root)
                        .map_err(FrontendError::from)?;
                    let dep_root = PathBuf::from(loaded.identity.canonical_root.clone());
                    self.resolved_dependencies.push(ResolvedDependencyPackage {
                        alias: effective.alias.clone(),
                        root: dep_root.clone(),
                        name: loaded.identity.display_name.clone(),
                        version: String::new(),
                        source_kind: PackageDependencySourceKind::Internal,
                        evaluation_mode: effective.evaluation_mode,
                    });
                    self.visit(&dep_root, origin_root, false, true, &child_follows)?;
                }
            }
        }

        self.active_stack.pop();
        Ok(())
    }
}

fn resolve_workspace_fetch(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FetchResolution> {
    let preparation = prepare_workspace_packages_with_config(workspace, config)?;
    let package_store_root = select_package_store_root(config, workspace);
    let git_store_root = select_git_store_root(config, workspace);
    let git_session =
        fol_package::PackageGitSourceSession::new(workspace.git_cache_root.clone(), git_store_root);
    let mut package_session =
        fol_package::PackageSession::with_config(preparation.package_config.clone());
    let root_overrides = collect_root_resolution_overrides(workspace, config)?;
    let fetch_options = fol_package::PackageGitFetchOptions {
        offline: config.offline_fetch,
        refresh: config.refresh_fetch,
    };
    let existing_lockfile = if config.locked_fetch {
        Some(load_existing_lockfile(workspace)?)
    } else {
        None
    };
    let mvs_graph = if existing_lockfile.is_none() {
        resolve_mvs_selections(
            &preparation,
            &root_overrides,
            &package_store_root,
            &git_session,
            &mut package_session,
            fetch_options,
        )?
    } else {
        MvsResolvedGraph {
            semver_selections: BTreeMap::new(),
            pinned_non_semver: BTreeMap::new(),
        }
    };

    let mut pass = ProjectionPass {
        workspace,
        config,
        package_store_root: &package_store_root,
        git_session: &git_session,
        package_session: &mut package_session,
        root_overrides: &root_overrides,
        existing_lockfile: existing_lockfile.as_ref(),
        mvs_graph: &mvs_graph,
        fetch_options,
        active_stack: Vec::new(),
        seen_visits: BTreeSet::new(),
        seen_resolved_packages: BTreeSet::new(),
        resolved_packages: Vec::new(),
        resolved_dependencies: Vec::new(),
        raw_git_lock_entries: Vec::new(),
        seen_lock_keys: BTreeSet::new(),
        alias_owners: BTreeMap::new(),
        seen_git_lock_pairs: BTreeSet::new(),
        repaired_materializations: 0,
        transitive_warnings: BTreeSet::new(),
    };

    for package in &preparation.packages {
        let canonical =
            std::fs::canonicalize(&package.root).unwrap_or_else(|_| package.root.clone());
        pass.visit(&canonical, &canonical, true, false, &BTreeMap::new())?;
    }

    let mut collision_warnings = Vec::new();
    for (alias, owner) in &pass.alias_owners {
        if owner.collided {
            let unscoped = package_store_root.join(alias);
            remove_store_slot_if_safe(&unscoped, &[owner.target.as_path()])?;
            let mut pairs = owner.parent_labels.clone();
            pairs.sort();
            pairs.dedup();
            let details = pairs
                .iter()
                .map(|(parent, rev)| format!("{parent} -> {rev}"))
                .collect::<Vec<_>>()
                .join(", ");
            collision_warnings.push(format!("{alias} split: {details}"));
        }
    }

    let mut locators_by_alias: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for (_, alias, entry) in &pass.raw_git_lock_entries {
        locators_by_alias
            .entry(alias.clone())
            .or_default()
            .insert(entry.locator.clone());
    }
    let mut git_lock_entries: Vec<fol_package::PackageLockEntry> = Vec::new();
    let mut emitted_keys: BTreeSet<(String, String, String)> = BTreeSet::new();
    for (parent, alias, mut entry) in pass.raw_git_lock_entries {
        if locators_by_alias
            .get(&alias)
            .is_some_and(|targets| targets.len() > 1)
        {
            entry.alias = scoped_lock_alias(&parent, &alias);
        }
        let dedup_key = (
            entry.alias.clone(),
            entry.locator.clone(),
            entry.selected_revision.clone(),
        );
        if emitted_keys.insert(dedup_key) {
            git_lock_entries.push(entry);
        }
    }

    git_lock_entries.sort_by(|left, right| {
        left.alias
            .cmp(&right.alias)
            .then_with(|| left.locator.cmp(&right.locator))
    });
    let lockfile = fol_package::PackageLockfile::new(git_lock_entries);
    if let Some(existing_lockfile) = &existing_lockfile {
        let existing_pairs = existing_lockfile
            .entries
            .iter()
            .map(|entry| (entry.alias.clone(), entry.locator.clone()))
            .collect::<BTreeSet<_>>();
        if existing_pairs != pass.seen_git_lock_pairs {
            return Err(lock_mismatch_error(
                "build.fol git dependencies do not match the aliases pinned in fol.lock",
            ));
        }
    }

    let resolved_packages = pass.resolved_packages;
    let resolved_dependencies = pass.resolved_dependencies;
    let repaired_materializations = pass.repaired_materializations;
    let transitive_warnings = pass.transitive_warnings.into_iter().collect();

    Ok(FetchResolution {
        preparation,
        resolved_packages,
        resolved_dependencies,
        lockfile,
        lockfile_path: lockfile_path(workspace),
        package_store_root,
        repaired_materializations,
        collision_warnings,
        transitive_warnings,
    })
}

fn load_existing_lockfile(
    workspace: &FrontendWorkspace,
) -> FrontendResult<fol_package::PackageLockfile> {
    let path = lockfile_path(workspace);
    if !path.is_file() {
        return Err(FrontendError::new(
            crate::FrontendErrorKind::InvalidInput,
            format!(
                "locked fetch requires an existing fol.lock at '{}'",
                path.display()
            ),
        )
        .with_note("run `fol pack fetch` first to create fol.lock"));
    }
    fol_package::read_package_lockfile(&path).map_err(FrontendError::from)
}

fn lock_mismatch_error(message: impl Into<String>) -> FrontendError {
    FrontendError::new(crate::FrontendErrorKind::InvalidInput, message.into())
        .with_note("run `fol pack fetch` or `fol pack update` to refresh fol.lock")
        .with_note("use `fol pack fetch --locked` only when build.fol and fol.lock are intentionally in sync")
}

fn with_fetch_guidance(mut error: FrontendError, config: &FrontendConfig) -> FrontendError {
    let message = error.message().to_ascii_lowercase();
    if config.offline_fetch {
        error = error.with_note(
            "offline mode only works when the git source already exists in the local cache",
        );
    }
    if config.locked_fetch {
        error = error.with_note(
            "locked mode requires build.fol and fol.lock to describe the same git dependencies",
        );
    }
    if message.contains("permission denied")
        || message.contains("could not read from remote repository")
        || message.contains("authentication failed")
    {
        error = error.with_note(
            "check that your git remote credentials and SSH keys are available to `git`",
        );
    }
    if message.contains("could not resolve host")
        || message.contains("name or service not known")
        || message.contains("failed to connect")
    {
        error = error.with_note("check your network connection or rerun with `fol pack fetch --offline` after warming the cache");
    }
    error
}

fn prune_stale_git_materializations(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    lockfile: &fol_package::PackageLockfile,
) -> FrontendResult<usize> {
    let package_store_root = select_package_store_root(config, workspace);
    let workspace_local_root = workspace.root.root.join(".fol");
    if !package_store_root.starts_with(&workspace_local_root) {
        return Ok(0);
    }
    let git_store_root = package_store_root.join("git");
    if !git_store_root.is_dir() {
        return Ok(0);
    }

    let live_roots = lockfile
        .entries
        .iter()
        .filter_map(|entry| {
            let base_locator = entry
                .locator
                .split_once('#')
                .map_or(entry.locator.as_str(), |(base, _)| base);
            let locator = fol_package::parse_package_locator(base_locator).ok()?;
            let path =
                fol_package::git_store_path(&git_store_root, &locator, &entry.selected_revision);
            Some(std::fs::canonicalize(&path).unwrap_or(path))
        })
        .collect::<BTreeSet<_>>();
    let mut removed = 0usize;
    let mut stack = vec![git_store_root];

    while let Some(root) = stack.pop() {
        for entry in std::fs::read_dir(&root).map_err(FrontendError::from)? {
            let entry = entry.map_err(FrontendError::from)?;
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let file_name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or_default();
            if file_name.starts_with("rev_") {
                let canonical = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
                if live_roots
                    .iter()
                    .any(|live| live != &canonical && live.starts_with(&canonical))
                {
                    stack.push(path);
                } else if !live_roots.contains(&canonical) {
                    std::fs::remove_dir_all(&path).map_err(FrontendError::from)?;
                    removed += 1;
                }
            } else {
                stack.push(path);
            }
        }
    }

    Ok(removed)
}

fn diff_lockfile_revisions(
    previous: &fol_package::PackageLockfile,
    next: &fol_package::PackageLockfile,
) -> FrontendResult<Vec<LockRevisionChange>> {
    let mut changes = Vec::new();
    for next_entry in &next.entries {
        if let Some(previous_entry) = previous
            .entries
            .iter()
            .find(|entry| entry.alias == next_entry.alias)
        {
            if previous_entry.selected_revision != next_entry.selected_revision {
                changes.push(LockRevisionChange {
                    alias: next_entry.alias.clone(),
                    previous_revision: previous_entry.selected_revision.clone(),
                    next_revision: next_entry.selected_revision.clone(),
                });
            }
        }
    }
    Ok(changes)
}

fn render_update_summary(fetch_summary: &str, revision_changes: &[LockRevisionChange]) -> String {
    let mut lines = vec![fetch_summary.replacen("prepared", "updated", 1)];
    if revision_changes.is_empty() {
        lines.push("pinned revisions unchanged".to_string());
    } else {
        lines.push(format!("revisions changed: {}", revision_changes.len()));
        for change in revision_changes {
            lines.push(format!(
                "{}: {} -> {}",
                change.alias, change.previous_revision, change.next_revision
            ));
        }
    }
    lines.join("\n")
}

fn absolute_dependency_root(package_root: &Path, target: &str) -> PathBuf {
    let path = Path::new(target);
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        package_root.join(path)
    }
}

fn locator_use_path_segments(
    locator: &fol_package::PackageLocator,
) -> Vec<fol_parser::ast::UsePathSegment> {
    locator
        .path_segments
        .iter()
        .enumerate()
        .map(|(index, spelling)| fol_parser::ast::UsePathSegment {
            separator: (index > 0).then_some(fol_parser::ast::UsePathSeparator::Slash),
            spelling: spelling.clone(),
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        fetch_workspace, fetch_workspace_with_config, prepare_workspace_packages,
        select_package_store_root,
    };
    use crate::{FrontendConfig, FrontendWorkspace, PackageRoot, WorkspaceRoot};
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
    };

    fn semantic_bin_build() -> &'static str {
        concat!(
            "pro[] build(): non = {\n",
            "    var build = .build();\n",
            "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "    var graph = .graph();\n",
            "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
            "    graph.install(app);\n",
            "    graph.add_run(app);\n",
            "};\n",
        )
    }

    fn semantic_lib_build(name: &str) -> String {
        format!(
            concat!(
                "pro[] build(): non = {{\n",
                "    var build = .build();\n",
                "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                "    var graph = .graph();\n",
                "    var lib = graph.add_static_lib({{ name = \"{name}\", root = \"src/lib.fol\" }});\n",
                "    graph.install(lib);\n",
                "}};\n",
            ),
            name = name
        )
    }

    fn temp_root(label: &str) -> fol_testkit::TempFixture {
        fol_testkit::TempFixture::new(&format!("fol_frontend_fetch_{label}"))
    }

    #[test]
    fn package_preparation_reads_formal_workspace_members() {
        let root = fol_testkit::TempFixture::new("fol_frontend_prepare");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: Some(root.join("std")),
            package_store_root_override: Some(root.join(".fol/pkg")),
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        let preparation = prepare_workspace_packages(&workspace).unwrap();

        assert_eq!(preparation.packages.len(), 1);
        assert_eq!(preparation.packages[0].root, app);
        assert_eq!(preparation.packages[0].name, "app");
        assert_eq!(
            preparation.package_config.package_store_root,
            Some(root.join(".fol/pkg").to_string_lossy().to_string())
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn package_preparation_rejects_members_without_formal_build_files() {
        let root = fol_testkit::TempFixture::new("fol_frontend_prepare_missing");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app)],
            std_root_override: None,
            package_store_root_override: None,
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        let error = prepare_workspace_packages(&workspace).unwrap_err();

        assert_eq!(error.kind(), crate::FrontendErrorKind::PackageFailed);
        assert!(error.message().contains("build file"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fetch_workspace_returns_a_command_result_for_prepared_members() {
        let root = fol_testkit::TempFixture::new("fol_frontend_fetch");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: None,
            package_store_root_override: None,
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        let result = fetch_workspace(&workspace).unwrap();

        assert_eq!(result.command, "fetch");
        assert!(result
            .summary
            .contains("prepared 1 workspace package(s) and resolved 1 package root(s) into"));
        assert_eq!(result.artifacts.len(), 5);
        assert_eq!(result.artifacts[4].path, Some(app));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fetch_local_dependency_aliases_materialize_and_refresh() {
        let root = temp_root("local_aliases");
        let app = root.join("app");
        let shared = app.join("shared");
        fs::create_dir_all(shared.join("src")).unwrap();
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(shared.join("build.fol"), semantic_lib_build("shared")).unwrap();
        fs::write(shared.join("src/lib.fol"), "var[exp] answer: int = 7;\n").unwrap();
        fs::write(shared.join("src/obsolete.fol"), "var[exp] old: int = 1;\n").unwrap();
        fs::write(
            app.join("build.fol"),
            concat!(
            "pro[] build(): non = {\n",
            "var build = .build();\n",
            "build.meta({ name = \"app\", version = \"0.1.0\" });\n",
            "build.add_dep({ alias = \"first\", source = \"loc\", target = \"shared\" });\n",
            "build.add_dep({ alias = \"second\", source = \"loc\", target = \"shared\" });\n",
            "var graph = build.graph();\n",
            "graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
            "};\n",
        ),
        )
        .unwrap();
        fs::write(
            app.join("src/main.fol"),
            concat!(
                "use first: pkg = {\"first\"};\n",
                "fun[] main(): int = { return first::answer; };\n",
            ),
        )
        .unwrap();
        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(app.clone()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: None,
            package_store_root_override: Some(app.join(".fol/pkg")),
            build_root: app.join(".fol/build"),
            cache_root: app.join(".fol/cache"),
            git_cache_root: app.join(".fol/cache/git"),
            install_prefix: app.join(".fol/install"),
        };
        fetch_workspace(&workspace).unwrap();
        for alias in ["first", "second"] {
            let path = app.join(".fol/pkg").join(alias);
            assert!(path.join("build.fol").is_file(), "missing alias {alias}");
            assert_eq!(
                fs::read_to_string(path.join("src/lib.fol")).unwrap(),
                "var[exp] answer: int = 7;\n"
            );
        }
        fs::write(shared.join("src/lib.fol"), "var[exp] answer: int = 9;\n").unwrap();
        fs::remove_file(shared.join("src/obsolete.fol")).unwrap();
        fetch_workspace(&workspace).unwrap();
        for alias in ["first", "second"] {
            let path = app.join(".fol/pkg").join(alias);
            assert_eq!(
                fs::read_to_string(path.join("src/lib.fol")).unwrap(),
                "var[exp] answer: int = 9;\n"
            );
            assert!(!path.join("src/obsolete.fol").exists());
        }
        assert!(shared.join("build.fol").is_file());
    }

    #[test]
    fn fetch_workspace_materializes_internal_standard_dependencies_under_alias() {
        let root = temp_root("internal_standard");
        let app = root.join("app");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(
            app.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
                "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
                "    var graph = build.graph();\n",
                "    graph.add_exe({ name = \"app\", root = \"src/main.fol\", fol_model = \"memo\" });\n",
                "};\n",
            ),
        )
        .unwrap();
        fs::write(
            app.join("src/main.fol"),
            "fun[] main(): int = { return 0; };\n",
        )
        .unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: None,
            package_store_root_override: Some(root.join(".fol/pkg")),
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        let result = fetch_workspace(&workspace).unwrap();
        let std_alias_root = root.join(".fol/pkg/std");

        assert!(result
            .artifacts
            .iter()
            .any(|artifact| artifact.label == "std:internal:eager"));
        assert!(std_alias_root.join("build.fol").is_file());
        assert!(std_alias_root.join("fmt/root.fol").is_file());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn package_store_root_selection_prefers_frontend_config_then_workspace_then_default() {
        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(PathBuf::from("/tmp/demo")),
            members: Vec::new(),
            std_root_override: None,
            package_store_root_override: Some(PathBuf::from("/tmp/demo/ws-pkg")),
            build_root: PathBuf::from("/tmp/demo/.fol/build"),
            cache_root: PathBuf::from("/tmp/demo/.fol/cache"),
            git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
            install_prefix: PathBuf::from("/tmp/demo/.fol/install"),
        };
        let config = FrontendConfig {
            package_store_root_override: Some(PathBuf::from("/tmp/demo/config-pkg")),
            ..FrontendConfig::default()
        };

        assert_eq!(
            select_package_store_root(&config, &workspace),
            PathBuf::from("/tmp/demo/config-pkg")
        );
        assert_eq!(
            select_package_store_root(&FrontendConfig::default(), &workspace),
            PathBuf::from("/tmp/demo/ws-pkg")
        );
        assert_eq!(
            select_package_store_root(
                &FrontendConfig::default(),
                &FrontendWorkspace {
                    package_store_root_override: None,
                    git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
                    ..workspace
                }
            ),
            PathBuf::from("/tmp/demo/.fol/pkg")
        );
    }

    #[test]
    fn fetch_summary_prefers_configured_store_root_in_reported_artifacts() {
        let root = fol_testkit::TempFixture::new("fol_frontend_fetch_summary");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("build.fol"), semantic_bin_build()).unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: None,
            package_store_root_override: Some(root.join(".fol/ws-pkg")),
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };
        let config = FrontendConfig {
            package_store_root_override: Some(root.join(".fol/config-pkg")),
            ..FrontendConfig::default()
        };

        let result = fetch_workspace_with_config(&workspace, &config).unwrap();

        assert_eq!(result.artifacts[0].path, Some(root.join(".fol/config-pkg")));
        assert_eq!(result.artifacts[1].path, Some(root.join(".fol/cache")));
        assert_eq!(result.artifacts[2].path, Some(root.join(".fol/cache/git")));
        assert_eq!(result.artifacts[4].path, Some(app));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fetch_workspace_materializes_git_manifest_dependencies_and_writes_lockfile() {
        let root = temp_root("git_dep");
        let app = root.join("app");
        let remote = root.join("remote-logtiny");
        create_package_repo(&remote, "logtiny", "0.1.0");
        fs::create_dir_all(app.join("src")).expect("should create app package");
        fs::write(
            app.join("build.fol"),
            format!(
                concat!(
                    "pro[] build(): non = {{\n",
                    "    var build = .build();\n",
                    "    build.meta({{ name = \"app\", version = \"0.1.0\" }});\n",
                    "    build.add_dep({{ alias = \"logtiny\", source = \"git\", target = \"git+file://{}\" }});\n",
                    "    build.add_dep({{ alias = \"logtiny_alt\", source = \"git\", target = \"git+file://{}\" }});\n",
                    "    var graph = build.graph();\n",
                    "    var app = graph.add_exe({{ name = \"app\", root = \"src/main.fol\" }});\n",
                    "    graph.install(app);\n",
                    "    graph.add_run(app);\n",
                    "}};\n",
                ),
                remote.display(),
                remote.display()
            ),
        )
        .expect("should write app build");
        fs::write(app.join("src/main.fol"), "var[exp] answer: int = 1;\n")
            .expect("should write app source");

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app.clone())],
            std_root_override: None,
            package_store_root_override: Some(root.join(".fol/pkg")),
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        let result = fetch_workspace(&workspace).expect("fetch should succeed");

        assert!(root.join("fol.lock").is_file());
        let lockfile =
            fs::read_to_string(root.join("fol.lock")).expect("lockfile should be readable");
        let parsed = fol_package::parse_package_lockfile(&lockfile).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        let [primary, alternate] = parsed.entries.as_slice() else {
            unreachable!()
        };
        assert_eq!(primary.alias, "logtiny");
        assert_eq!(alternate.alias, "logtiny_alt");
        assert_eq!(primary.selected_revision, alternate.selected_revision);
        assert_eq!(primary.materialized_root, alternate.materialized_root);
        for entry in &parsed.entries {
            assert_eq!(
                entry.source_kind,
                fol_package::PackageDependencySourceKind::Git
            );
            assert!(root
                .join(".fol/pkg")
                .join(&entry.alias)
                .join("src/lib.fol")
                .is_file());
        }
        fs::rename(&remote, root.join("offline-remote")).unwrap();
        fetch_workspace_with_config(
            &workspace,
            &FrontendConfig {
                locked_fetch: true,
                offline_fetch: true,
                ..FrontendConfig::default()
            },
        )
        .expect("locked offline fetch must resolve every alias with the upstream absent");
        assert_eq!(fs::read_to_string(root.join("fol.lock")).unwrap(), lockfile);
        assert!(result.artifacts.iter().any(|artifact| {
            artifact.label == "lockfile" && artifact.path == Some(root.join("fol.lock"))
        }));
        assert!(result.artifacts.iter().any(|artifact| {
            artifact
                .path
                .as_ref()
                .map(|path| path.to_string_lossy().contains("rev_"))
                .unwrap_or(false)
        }));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fetch_workspace_honors_std_root_override_and_syncs_std_only_aliases() {
        let root = temp_root("std_only_override");
        let custom_std = root.join("custom-std");
        fs::create_dir_all(custom_std.join("src")).unwrap();
        fs::write(custom_std.join("build.fol"), semantic_lib_build("std")).unwrap();
        fs::write(custom_std.join("src/lib.fol"), "var[exp] ok: int = 1;\n").unwrap();

        let app = root.join("app");
        fs::create_dir_all(app.join("src")).unwrap();
        fs::write(
            app.join("build.fol"),
            concat!(
                "pro[] build(): non = {\n",
                "    var build = .build();\n",
                "    build.meta({ name = \"app\", version = \"0.1.0\" });\n",
                "    build.add_dep({ alias = \"std\", source = \"internal\", target = \"standard\" });\n",
                "    var graph = build.graph();\n",
                "    var app = graph.add_exe({ name = \"app\", root = \"src/main.fol\" });\n",
                "    graph.install(app);\n",
                "};\n",
            ),
        )
        .unwrap();
        fs::write(
            app.join("src/main.fol"),
            "fun[] main(): int = { return 0; };\n",
        )
        .unwrap();

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(app)],
            std_root_override: None,
            package_store_root_override: None,
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };
        let config = FrontendConfig {
            std_root_override: Some(custom_std.clone()),
            ..FrontendConfig::default()
        };

        super::sync_local_dependencies_with_config(&workspace, &config)
            .expect("sync should link std-only internal aliases");
        assert!(root.join(".fol/pkg/std/build.fol").is_file());

        fetch_workspace_with_config(&workspace, &config)
            .expect("fetch should honor FrontendConfig --std-root");
        assert!(root.join(".fol/pkg/std/src/lib.fol").is_file());

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn fetch_workspace_scopes_colliding_aliases_across_members_under_locked_fetch() {
        let root = temp_root("colliding_alias_lock");
        let repo_a = root.join("remote-a");
        let repo_b = root.join("remote-b");
        create_package_repo(&repo_a, "dep_a", "0.1.0");
        create_package_repo(&repo_b, "dep_b", "0.1.0");

        let member_a = root.join("member_a");
        let member_b = root.join("member_b");
        for (dir, name, repo) in [
            (&member_a, "member_a", &repo_a),
            (&member_b, "member_b", &repo_b),
        ] {
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("build.fol"),
                format!(
                    concat!(
                        "pro[] build(): non = {{\n",
                        "    var build = .build();\n",
                        "    build.meta({{ name = \"{name}\", version = \"0.1.0\" }});\n",
                        "    build.add_dep({{ alias = \"dep\", source = \"git\", target = \"git+file://{repo}\" }});\n",
                        "    var graph = build.graph();\n",
                        "    var app = graph.add_exe({{ name = \"{name}\", root = \"src/main.fol\" }});\n",
                        "    graph.install(app);\n",
                        "}};\n",
                    ),
                    name = name,
                    repo = repo.display(),
                ),
            )
            .unwrap();
            fs::write(
                dir.join("src/main.fol"),
                "fun[] main(): int = { return 0; };\n",
            )
            .unwrap();
        }

        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(root.to_path_buf()),
            members: vec![PackageRoot::new(member_a), PackageRoot::new(member_b)],
            std_root_override: None,
            package_store_root_override: Some(root.join(".fol/pkg")),
            build_root: root.join(".fol/build"),
            cache_root: root.join(".fol/cache"),
            git_cache_root: root.join(".fol/cache/git"),
            install_prefix: root.join(".fol/install"),
        };

        fetch_workspace(&workspace).expect("initial fetch with colliding aliases should succeed");
        let lockfile_text = fs::read_to_string(root.join("fol.lock")).unwrap();
        let parsed = fol_package::parse_package_lockfile(&lockfile_text).unwrap();
        assert_eq!(parsed.entries.len(), 2);
        assert!(parsed.entries.iter().any(|e| e.alias == "member_a::dep"));
        assert!(parsed.entries.iter().any(|e| e.alias == "member_b::dep"));
        assert!(root.join(".fol/pkg/member_a__dep/build.fol").is_file());
        assert!(root.join(".fol/pkg/member_b__dep/build.fol").is_file());

        fetch_workspace_with_config(
            &workspace,
            &FrontendConfig {
                locked_fetch: true,
                ..FrontendConfig::default()
            },
        )
        .expect("locked fetch with colliding aliases should succeed");

        fs::remove_dir_all(root).ok();
    }

    #[test]
    #[cfg(unix)]
    fn copy_package_projection_rejects_symlink_escape_and_cycle() {
        let root = temp_root("projection_symlink");
        let outside = root.join("outside.txt");
        let src = root.join("src");
        let dst = root.join("dst");
        fs::create_dir_all(&src).unwrap();
        fs::write(&outside, "secret").unwrap();
        std::os::unix::fs::symlink(&outside, src.join("escape.txt")).unwrap();

        let err = super::copy_package_projection(&src, &dst)
            .expect_err("escaping symlink in projection must fail");
        assert!(err.message().contains("escapes"));

        let loop_src = root.join("loop_src");
        fs::create_dir_all(&loop_src).unwrap();
        std::os::unix::fs::symlink(&loop_src, loop_src.join("loop")).unwrap();
        let err = super::copy_package_projection(&loop_src, &dst)
            .expect_err("symlink loop in projection must fail");
        assert!(err.message().contains("cycle"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn write_package_lockfile_rejects_newline_and_carriage_return_fields() {
        let root = temp_root("lockfile_newline_reject");
        fs::create_dir_all(&root).unwrap();
        let lock_path = root.join("fol.lock");

        for (label, alias, locator, revision, mat_root) in [
            (
                "alias_lf",
                "bad\nalias",
                "git+https://example.com/a",
                "abc",
                "/tmp/a",
            ),
            (
                "locator_cr",
                "dep",
                "git+https://example.com/a\rinject",
                "abc",
                "/tmp/a",
            ),
            (
                "rev_lf",
                "dep",
                "git+https://example.com/a",
                "abc\ndef",
                "/tmp/a",
            ),
            (
                "root_crlf",
                "dep",
                "git+https://example.com/a",
                "abc",
                "/tmp/a\r\nb",
            ),
        ] {
            let lockfile = fol_package::PackageLockfile::new(vec![fol_package::PackageLockEntry {
                alias: alias.to_string(),
                source_kind: fol_package::PackageDependencySourceKind::Git,
                locator: locator.to_string(),
                selected_revision: revision.to_string(),
                selected_tag: None,
                materialized_root: mat_root.to_string(),
            }]);
            let err = super::write_package_lockfile(&lock_path, &lockfile)
                .expect_err("lockfile fields with CR/LF must return an error");
            assert!(
                err.message()
                    .contains("must not contain newline characters"),
                "{label}: {}",
                err.message()
            );
            assert!(
                !lock_path.exists(),
                "{label}: invalid lockfile must not be written to disk"
            );
        }

        let valid = fol_package::PackageLockfile::new(vec![fol_package::PackageLockEntry {
            alias: "dep".to_string(),
            source_kind: fol_package::PackageDependencySourceKind::Git,
            locator: "git+https://example.com/a".to_string(),
            selected_revision: "deadbeef".to_string(),
            selected_tag: None,
            materialized_root: String::new(),
        }]);
        super::write_package_lockfile(&lock_path, &valid)
            .expect("valid lockfile should write cleanly");
        let parsed = fol_package::parse_package_lockfile(&fs::read_to_string(&lock_path).unwrap())
            .expect("written lockfile should parse back");
        assert_eq!(parsed, valid);

        fs::remove_dir_all(root).ok();
    }

    fn create_package_repo(root: &Path, name: &str, version: &str) {
        fs::create_dir_all(root.join("src")).expect("package repo should be creatable");
        fs::write(
            root.join("build.fol"),
            format!("name: {name}\nversion: {version}\n"),
        )
        .expect("package metadata should be writable");
        fs::write(root.join("build.fol"), semantic_lib_build(name))
            .expect("package build should be writable");
        fs::write(root.join("src/lib.fol"), "var[exp] level: int = 1;\n")
            .expect("package source should be writable");
        git(root, &["init"]);
        git(root, &["config", "user.name", "FOL"]);
        git(root, &["config", "user.email", "fol@example.com"]);
        git(root, &["add", "."]);
        git(
            root,
            &["commit", "--no-gpg-sign", "-m", "test: seed fixture"],
        );
    }

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .expect("git command should run");
        assert!(status.success(), "git {:?} should succeed", args);
    }
}

#[cfg(test)]
mod atomic_write_tests {
    use super::write_file_atomically;

    #[test]
    fn the_lockfile_is_replaced_whole_and_leaves_no_staging_file() {
        let root = fol_testkit::TempFixture::new("fol_lockfile_atomic");
        std::fs::create_dir_all(root.path()).unwrap();
        let lockfile = root.path().join("fol.lock");
        std::fs::write(&lockfile, "old\n").unwrap();

        write_file_atomically(&lockfile, "new contents\n").unwrap();

        assert_eq!(
            std::fs::read_to_string(&lockfile).unwrap(),
            "new contents\n"
        );
        let leftovers: Vec<_> = std::fs::read_dir(root.path())
            .unwrap()
            .flatten()
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name != "fol.lock")
            .collect();
        assert!(
            leftovers.is_empty(),
            "staging files left behind: {leftovers:?}"
        );
    }
}
