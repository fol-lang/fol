use crate::{
    FrontendArtifactKind, FrontendArtifactSummary, FrontendCommandResult, FrontendConfig,
    FrontendError, FrontendResult, FrontendWorkspace,
};
use fol_package::{
    DependencyBuildEvaluationMode, PackageDependencySourceKind, PackageLockEntry, PackageLockfile,
    PinPolicy, RevisionSelection, StoreLinks,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

mod graph;
mod overrides;
mod store;
#[cfg(test)]
mod tests;

use graph::{
    DependencyUse, GitRequest, GraphReader, PackageGraph, PackageSource, RevisionSources,
    SolvingGraph, Strictness,
};
use overrides::RootOverrides;
pub(crate) use store::write_file_atomically;
use store::Projection;

/// Inside a store, the revisions chosen for the graph with local overrides.
const OVERRIDES_LOCKFILE: &str = ".overrides.lock";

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

struct FetchResolution {
    preparation: FrontendPackagePreparation,
    graph: PackageGraph,
    lockfile: PackageLockfile,
    lockfile_path: PathBuf,
    /// What became of a lockfile that could not be read.
    replaced_lockfile: String,
    package_store_root: PathBuf,
    repaired_materializations: usize,
    warnings: Vec<String>,
}

/// Which repositories an update moves to their newest versions.
enum UpdateScope {
    Everything,
    Repositories(BTreeSet<String>),
}

/// What the project's lockfile holds.
enum LockState {
    Missing,
    /// Written by an older FOL.
    Old(u32),
    Damaged(FrontendError),
    Current(PackageLockfile),
}

impl LockState {
    fn read(path: &Path) -> Self {
        if !path.is_file() {
            return Self::Missing;
        }
        match fol_package::read_package_lockfile(path) {
            Ok(lockfile) => Self::Current(lockfile),
            Err(error) => match fol_package::declared_lockfile_version(path) {
                Some(version) if version < fol_package::LOCKFILE_VERSION => Self::Old(version),
                _ => Self::Damaged(error.into()),
            },
        }
    }

    fn entries(&self) -> &[PackageLockEntry] {
        match self {
            Self::Current(lockfile) => &lockfile.entries,
            _ => &[],
        }
    }

    fn selection(&self) -> RevisionSelection {
        match self {
            Self::Current(lockfile) => lockfile.selection(),
            _ => RevisionSelection::new(),
        }
    }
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

fn lockfile_path(workspace: &FrontendWorkspace) -> PathBuf {
    workspace.root.root.join("fol.lock")
}

fn render_dependency_mode_summary(dependencies: &[DependencyUse]) -> String {
    if dependencies.is_empty() {
        return String::new();
    }
    let count = |mode| {
        let same = dependencies.iter().filter(|found| found.mode == mode);
        same.count()
    };
    format!(
        "; dependency modes: eager={}, lazy={}, on-demand={}",
        count(DependencyBuildEvaluationMode::Eager),
        count(DependencyBuildEvaluationMode::Lazy),
        count(DependencyBuildEvaluationMode::OnDemand)
    )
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

fn canonical_members(workspace: &FrontendWorkspace) -> Vec<PathBuf> {
    workspace
        .members
        .iter()
        .map(|member| std::fs::canonicalize(&member.root).unwrap_or_else(|_| member.root.clone()))
        .collect()
}

/// The workspace with all of its members, as the store and the lockfile are
/// about all of them even when a command works on one.
fn whole_workspace(workspace: &FrontendWorkspace) -> FrontendWorkspace {
    let mut whole = workspace.clone();
    if !workspace.root.config_file.is_file() {
        return whole;
    }
    let declared = crate::workspace::load_workspace_config(&workspace.root)
        .and_then(|config| {
            crate::workspace::enumerate_member_packages(&workspace.root, &config.members)
        })
        .unwrap_or_default();
    let known: BTreeSet<PathBuf> = canonical_members(workspace).into_iter().collect();
    whole.members.extend(declared.into_iter().filter(|member| {
        let build_path = member.root.join("build.fol");
        let is_known = std::fs::canonicalize(&member.root).is_ok_and(|root| known.contains(&root));
        !is_known && fol_package::parse_package_metadata_from_build(&build_path).is_ok()
    }));
    whole
}

fn canonical_project_root(workspace: &FrontendWorkspace) -> PathBuf {
    let root = &workspace.root.root;
    std::fs::canonicalize(root).unwrap_or_else(|_| root.clone())
}

fn revision_sources<'a>(
    git: &'a fol_package::PackageGitSourceSession,
    links: &StoreLinks,
    offline: bool,
    strictness: Strictness,
) -> RevisionSources<'a> {
    let copies = links
        .packages
        .iter()
        .filter_map(|package| Some((package.git.clone()?, package.root.clone())))
        .collect();
    RevisionSources {
        git,
        copies,
        offline,
        strictness,
        repaired: BTreeSet::new(),
    }
}

/// Names a lockfile and the local overrides that change its graph.
fn overrides_fingerprint(lockfile: &str, overrides: &RootOverrides) -> Option<String> {
    let rules = &overrides.workspace_rules;
    let texts: Vec<String> = rules
        .iter()
        .flat_map(|(declared, path)| [declared.clone(), path.to_string_lossy().into_owned()])
        .collect();
    let parts = [lockfile]
        .into_iter()
        .chain(texts.iter().map(String::as_str));
    (!rules.is_empty()).then(|| fol_package::stable_hash(parts))
}

/// Tells about overrides without an effect, each of them once.
fn warn_about_unused_overrides(overrides: &RootOverrides) {
    static SHOWN: std::sync::Mutex<BTreeSet<String>> = std::sync::Mutex::new(BTreeSet::new());
    for warning in overrides.unused() {
        let mut shown = SHOWN
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if shown.insert(warning.clone()) {
            eprintln!("warning: {warning}");
        }
    }
}

/// Brings the store in line with the build files, the lockfile and the local
/// overrides before a build. It downloads nothing: what a fetch has to do
/// first is an error.
pub(crate) fn sync_local_dependencies_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<()> {
    if config.locked_fetch {
        return fetch_workspace_with_config(workspace, config).map(|_| ());
    }
    let workspace = &whole_workspace(workspace);
    let store_root = select_package_store_root(config, workspace);
    let overrides = RootOverrides::collect(workspace, config)?;
    let links = StoreLinks::read(&store_root);
    let lockfile_path = lockfile_path(workspace);
    let lock = LockState::read(&lockfile_path);
    let is_own_store = config.package_store_root_override.is_none()
        && workspace.package_store_root_override.is_none();
    let has_pins = match &lock {
        LockState::Current(lockfile) => !lockfile.entries.is_empty(),
        LockState::Missing => false,
        LockState::Old(_) | LockState::Damaged(_) => {
            std::fs::read_to_string(&lockfile_path).is_ok_and(|text| text.contains("\n- "))
        }
    };
    // A store that somebody filled by hand is not ours to change.
    if !is_own_store && links.is_none() && overrides.workspace_rules.is_empty() && !has_pins {
        return Ok(());
    }

    let links = links.unwrap_or_default();
    let fingerprint = overrides_fingerprint(&lock_identity(&lock), &overrides);
    let mut selection = lock.selection();
    if fingerprint.is_some() && fingerprint == links.overrides {
        let path = store_root.join(OVERRIDES_LOCKFILE);
        if let LockState::Current(lockfile) = LockState::read(&path) {
            selection = lockfile.selection();
        }
    }
    let git = fol_package::PackageGitSourceSession::new(
        workspace.git_cache_root.clone(),
        select_git_store_root(config, workspace),
    );
    let mut reader = GraphReader::new(
        canonical_members(workspace),
        &overrides,
        true,
        &store_root,
        crate::roots::std_root(config, workspace),
        revision_sources(&git, &links, true, Strictness::Build),
    );
    let project_root = canonical_project_root(workspace);
    let is_complete = std::cell::Cell::new(true);
    let graph = reader.build(&selection, &project_root, &|request| {
        is_complete.set(false);
        unpinned_error(&lock, request)
    })?;
    if is_complete.get() {
        warn_about_unused_overrides(&overrides);
    }
    store::project_packages(
        &graph,
        &store_root,
        &project_root,
        Projection::Missing,
        fingerprint.filter(|fingerprint| links.overrides.as_ref() == Some(fingerprint)),
    )
}

/// Does the same for the package that a single compiled file belongs to.
pub(crate) fn sync_dependencies_of_file(
    config: &FrontendConfig,
    file: &Path,
) -> FrontendResult<()> {
    let Some(root) = crate::discovery::discover_root_upward(file) else {
        return Ok(());
    };
    let Ok(mut workspace) = crate::workspace::load_frontend_workspace(&root, config) else {
        return Ok(());
    };
    let file = std::fs::canonicalize(file).unwrap_or_else(|_| file.to_path_buf());
    workspace.members.retain(|member| {
        std::fs::canonicalize(&member.root).is_ok_and(|root| file.starts_with(root))
            && fol_package::parse_package_metadata_from_build(&member.root.join("build.fol"))
                .is_ok_and(|metadata| {
                    let mut kinds = metadata.dependencies.iter().map(|found| found.source_kind);
                    kinds.any(|kind| kind != PackageDependencySourceKind::Internal)
                })
    });
    if workspace.members.is_empty() {
        return Ok(());
    }
    sync_local_dependencies_with_config(&workspace, config)
}

fn lock_identity(lock: &LockState) -> String {
    match lock {
        LockState::Current(lockfile) => lockfile.identity_hash(),
        _ => String::new(),
    }
}

/// The error of a build for a git dependency that the lockfile does not have.
/// Before the first fetch there is none: only an import of it is a mistake.
fn unpinned_error(lock: &LockState, request: &GitRequest) -> Option<FrontendError> {
    let asked = format!(
        "{} asks for the git dependency '{}' ({}, {})",
        request.asked_by, request.alias, request.locator.raw, request.request
    );
    let problem = match lock {
        LockState::Missing => return None,
        LockState::Old(_) => "but fol.lock was written by an older FOL",
        LockState::Damaged(error) => return Some(error.clone()),
        LockState::Current(_) => "but fol.lock has no revision for that request",
    };
    let error = FrontendError::new(
        crate::FrontendErrorKind::InvalidInput,
        format!("{asked}, {problem}"),
    );
    Some(
        error
            .with_note("run `fol pack fetch` after a change of dependencies, follows or overrides"),
    )
}

fn write_package_lockfile(path: &Path, lockfile: &PackageLockfile) -> FrontendResult<()> {
    let rendered = fol_package::try_render_package_lockfile(lockfile)?;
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
    fetch_with_scope(workspace, config, None)
}

fn fetch_with_scope(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    update: Option<&UpdateScope>,
) -> FrontendResult<FrontendCommandResult> {
    let progress = crate::progress::BuildProgress::start(config.output.mode, 2, "packages");
    progress.set_stage(
        crate::progress::StageKind::Fetch,
        "dependencies",
        None,
        true,
    );
    let resolution = resolve_workspace_fetch(workspace, config, update)
        .map_err(|error| with_fetch_guidance(error, config))?;
    progress.set_stage(crate::progress::StageKind::Install, "fol.lock", None, true);
    if !config.locked_fetch {
        write_package_lockfile(&resolution.lockfile_path, &resolution.lockfile)?;
    }
    let stale_pruned = prune_stale_git_materializations(workspace, config, &resolution)?;
    let timing = progress.finish();

    let counted = |count: usize, text: &str| match count {
        0 => String::new(),
        count => format!("; {}", text.replace("{}", &count.to_string())),
    };
    let warnings: String = resolution
        .warnings
        .iter()
        .map(|warning| format!("; warning: {warning}"))
        .collect();
    let mut result = FrontendCommandResult::new(
        "fetch",
        format!(
            "prepared {} workspace package(s) and resolved {} package root(s) into {}{}{}{}{warnings}{}",
            resolution.preparation.packages.len(),
            resolution.graph.packages.len(),
            resolution.package_store_root.display(),
            counted(
                resolution.repaired_materializations,
                "repaired {} missing pinned materialization(s)"
            ),
            counted(stale_pruned, "pruned {} stale git materialization(s)"),
            render_dependency_mode_summary(&resolution.graph.uses),
            resolution.replaced_lockfile,
        ),
    )
    .with_timing(timing);
    let mut artifact = |kind, label: String, path: PathBuf| {
        let summary = FrontendArtifactSummary::new(kind, label, Some(path));
        result.artifacts.push(summary);
    };
    let root = FrontendArtifactKind::PackageRoot;
    artifact(
        root,
        "package-store-root".to_string(),
        resolution.package_store_root,
    );
    artifact(
        root,
        "package-cache-root".to_string(),
        workspace.cache_root.clone(),
    );
    artifact(
        FrontendArtifactKind::CacheRoot,
        "git-cache-root".to_string(),
        workspace.git_cache_root.clone(),
    );
    artifact(root, "lockfile".to_string(), resolution.lockfile_path);
    let members = resolution.preparation.packages.into_iter();
    for member in members {
        artifact(root, member.name, member.root);
    }
    for package in resolution.graph.packages {
        if !package.is_member {
            artifact(root, package.name, package.root);
        }
    }
    for dependency in resolution.graph.uses {
        let source = match dependency.kind {
            PackageDependencySourceKind::Local => "loc",
            PackageDependencySourceKind::PackageStore => "pkg",
            PackageDependencySourceKind::Git => "git",
            PackageDependencySourceKind::Internal => "internal",
        };
        let label = format!("{}:{source}:{}", dependency.alias, dependency.mode.as_str());
        artifact(root, label, dependency.root);
    }
    Ok(result)
}

pub fn fetch_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    fetch_workspace_with_config(workspace, &FrontendConfig::default())
}

/// Moves the pinned revisions forward: a branch to its last commit and a
/// version requirement to the newest version it accepts.
pub fn update_workspace_with_config(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    update_workspace_packages(workspace, config, &[])
}

/// Updates the named packages, or every package without a name. A name is the
/// package's own or its alias in a workspace member.
pub fn update_workspace_packages(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    names: &[String],
) -> FrontendResult<FrontendCommandResult> {
    let before = LockState::read(&lockfile_path(workspace));
    let config = FrontendConfig {
        locked_fetch: false,
        ..config.clone()
    };
    let scope = if names.is_empty() {
        UpdateScope::Everything
    } else {
        named_repositories(workspace, &config, &before, names)?
    };
    let mut result = fetch_with_scope(workspace, &config, Some(&scope))?;
    result.command = "update".to_string();
    let after = LockState::read(&lockfile_path(workspace));
    let changes = describe_lock_changes(before.entries(), after.entries());
    let summary = result.summary.replacen("prepared", "updated", 1);
    result.summary = if changes.is_empty() {
        format!("{summary}\npinned revisions unchanged")
    } else {
        format!(
            "{summary}\nrevisions changed: {}\n{}",
            changes.len(),
            changes.join("\n")
        )
    };
    Ok(result)
}

pub fn update_workspace(workspace: &FrontendWorkspace) -> FrontendResult<FrontendCommandResult> {
    update_workspace_with_config(workspace, &FrontendConfig::default())
}

fn named_repositories(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    lock: &LockState,
    names: &[String],
) -> FrontendResult<UpdateScope> {
    let overrides = RootOverrides::collect(workspace, config)?;
    let mut repositories = BTreeSet::new();
    for name in names {
        let pinned = lock.entries().iter().filter(|entry| entry.package == *name);
        let found: BTreeSet<String> = pinned
            .map(PackageLockEntry::repository_identity)
            .chain(overrides.repository_of_alias(name))
            .collect();
        if found.is_empty() {
            let known: BTreeSet<&str> = lock
                .entries()
                .iter()
                .map(|entry| entry.package.as_str())
                .collect();
            let known: Vec<&str> = known.into_iter().collect();
            return Err(FrontendError::new(
                crate::FrontendErrorKind::InvalidInput,
                format!("there is no git package '{name}' to update"),
            )
            .with_note(format!("fol.lock has: {}", known.join(", "))));
        }
        repositories.extend(found);
    }
    Ok(UpdateScope::Repositories(repositories))
}

/// The packages whose pinned revisions differ, with the old and the new ones.
fn describe_lock_changes(before: &[PackageLockEntry], after: &[PackageLockEntry]) -> Vec<String> {
    let mut changes: BTreeMap<String, (String, BTreeSet<String>, BTreeSet<String>)> =
        BTreeMap::new();
    for (entries, is_after) in [(before, false), (after, true)] {
        for entry in entries {
            let known = changes.entry(entry.repository_identity()).or_default();
            known.0 = entry.package.clone();
            let short: String = entry.selected_revision.chars().take(12).collect();
            let revision = match &entry.selected_tag {
                Some(tag) => format!("{tag} ({short})"),
                None => short,
            };
            if is_after {
                known.2.insert(revision);
            } else {
                known.1.insert(revision);
            }
        }
    }
    changes
        .into_values()
        .filter(|(_, before, after)| before != after)
        .map(|(package, before, after)| {
            let list = |only: &BTreeSet<String>, other: &BTreeSet<String>| {
                let list: Vec<&str> = only.difference(other).map(String::as_str).collect();
                if list.is_empty() {
                    "none".to_string()
                } else {
                    list.join(", ")
                }
            };
            format!(
                "{package}: {} -> {}",
                list(&before, &after),
                list(&after, &before)
            )
        })
        .collect()
}

/// Combines the answers of a graph into one entry for each package.
fn lock_entries(
    reader: &GraphReader<'_>,
    selection: &RevisionSelection,
    checkouts: impl Fn(&str, &str) -> Option<String>,
) -> Vec<PackageLockEntry> {
    let mut answers: BTreeMap<(&str, &str), Vec<_>> = BTreeMap::new();
    for ((repository, request), selected) in selection {
        let known = answers.entry((repository, &selected.revision)).or_default();
        known.push((request, &selected.tag));
    }
    answers
        .into_iter()
        .map(|((repository, revision), answers)| {
            let locator = reader.locator(repository).map(|locator| &locator.raw);
            let fallback = repository.rsplit('/').next().unwrap_or(repository);
            PackageLockEntry {
                package: checkouts(repository, revision).unwrap_or_else(|| fallback.to_string()),
                repository: locator.cloned().unwrap_or_else(|| repository.to_string()),
                selected_revision: revision.to_string(),
                selected_tag: graph::preferred_tag(
                    answers.iter().filter_map(|(_, tag)| tag.as_ref()),
                ),
                wants: answers
                    .into_iter()
                    .map(|(request, _)| request.clone())
                    .collect(),
            }
        })
        .collect()
}

fn resolve_workspace_fetch(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    update: Option<&UpdateScope>,
) -> FrontendResult<FetchResolution> {
    let preparation = prepare_workspace_packages_with_config(workspace, config)?;
    let workspace = &whole_workspace(workspace);
    let package_store_root = select_package_store_root(config, workspace);
    let project_root = canonical_project_root(workspace);
    let lockfile_path = lockfile_path(workspace);
    let git = fol_package::PackageGitSourceSession::new(
        workspace.git_cache_root.clone(),
        select_git_store_root(config, workspace),
    );
    let overrides = RootOverrides::collect(workspace, config)?;
    let links = StoreLinks::read(&package_store_root).unwrap_or_default();
    let lock = LockState::read(&lockfile_path);
    let is_newer = fol_package::declared_lockfile_version(&lockfile_path)
        .is_some_and(|version| version > fol_package::LOCKFILE_VERSION);
    if let (LockState::Damaged(error), true) = (&lock, is_newer) {
        return Err(error.clone());
    }
    let reader = |with_workspace: bool| {
        GraphReader::new(
            canonical_members(workspace),
            &overrides,
            with_workspace,
            &package_store_root,
            crate::roots::std_root(config, workspace),
            revision_sources(&git, &links, config.offline_fetch, Strictness::Fetch),
        )
    };
    let mut committed = reader(false);
    let mut warnings = Vec::new();

    let (selection, lockfile) = if config.locked_fetch {
        let lockfile = load_existing_lockfile(workspace)?;
        let selection = lockfile.selection();
        check_lock_covers_graph(&mut committed, &selection)?;
        (selection, lockfile)
    } else {
        let policy = |repository: &str| match update {
            Some(UpdateScope::Everything) => PinPolicy::Newest,
            Some(UpdateScope::Repositories(named)) if named.contains(repository) => {
                PinPolicy::Newest
            }
            _ if config.refresh_fetch => PinPolicy::Refresh,
            _ => PinPolicy::Keep,
        };
        solve_committed_graph(
            &mut committed,
            &overrides,
            &lock,
            &policy,
            config,
            &mut warnings,
        )?
    };

    let has_local_overrides = !overrides.workspace_rules.is_empty();
    let fingerprint = overrides_fingerprint(&lockfile.identity_hash(), &overrides);
    let overrides_lockfile_path = package_store_root.join(OVERRIDES_LOCKFILE);
    let (mut built, selection) = if has_local_overrides {
        let mut local = reader(true);
        let selection = solve_local_graph(
            &mut local,
            &selection,
            &LockState::read(&overrides_lockfile_path),
            update.is_some(),
            config,
        )?;
        (local, selection)
    } else {
        (committed, selection)
    };

    let graph = built.build(&selection, &project_root, &|request| {
        Some(lock_mismatch_error(format!(
            "{} asks for the git dependency '{}' ({}), which fol.lock does not pin",
            request.asked_by, request.alias, request.request
        )))
    })?;
    warnings.extend(split_warnings(&graph));
    warnings.extend(built.warnings.iter().cloned());
    warnings.extend(moved_tag_warnings(&built, &graph, &git));
    warnings.extend(overrides.unused());

    store::project_packages(
        &graph,
        &package_store_root,
        &project_root,
        Projection::Complete,
        fingerprint,
    )?;
    if has_local_overrides {
        let entries = lock_entries(&built, &selection, |_, _| None);
        let lockfile = PackageLockfile::new(entries);
        std::fs::create_dir_all(&package_store_root)?;
        write_package_lockfile(&overrides_lockfile_path, &lockfile)?;
    } else if overrides_lockfile_path.is_file() {
        std::fs::remove_file(&overrides_lockfile_path)?;
    }

    let replaced_lockfile = match &lock {
        _ if config.locked_fetch => String::new(),
        LockState::Damaged(error) => {
            let line = error
                .diagnostics()
                .first()
                .and_then(|found| found.primary_location())
                .map_or(1, |place| place.line);
            format!(
                "; replaced the damaged lockfile '{}' (line {line}: {}), its pinned revisions are lost",
                lockfile_path.display(),
                error.message()
            )
        }
        LockState::Old(version) => format!(
            "; replaced the lockfile of version {version}, so every version was chosen again"
        ),
        LockState::Missing | LockState::Current(_) => String::new(),
    };
    Ok(FetchResolution {
        preparation,
        repaired_materializations: if config.locked_fetch {
            built.sources.repaired.len()
        } else {
            0
        },
        graph,
        lockfile,
        lockfile_path,
        replaced_lockfile,
        package_store_root,
        warnings,
    })
}

/// Solves the graph that everybody with these sources has, which is the one
/// that `fol.lock` describes. Local overrides are left out of it.
fn solve_committed_graph(
    reader: &mut GraphReader<'_>,
    overrides: &RootOverrides,
    lock: &LockState,
    policy: &dyn Fn(&str) -> PinPolicy,
    config: &FrontendConfig,
    warnings: &mut Vec<String>,
) -> FrontendResult<(RevisionSelection, PackageLockfile)> {
    let optional = |repository: &str| overrides.replaces_repository(repository);
    let mut solving = SolvingGraph::new(
        reader,
        lock.selection(),
        policy,
        &optional,
        fol_package::PackageGitFetchOptions {
            offline: config.offline_fetch,
            refresh: config.refresh_fetch,
        },
    );
    let solved = fol_package::solve_revisions(&mut solving)?;
    let mut selection = solved.selection;
    reader.forget_reached();
    reader.reach(&selection)?;
    let mut entries = lock_entries(reader, &selection, |repository, revision| {
        let locator = reader.locator(repository)?;
        let store = reader.sources.git.store_base_root();
        let checkout = fol_package::git_store_path(store, locator, revision);
        let copy = reader
            .sources
            .copies
            .get(&(repository.to_string(), revision.to_string()));
        reader
            .package_name(&checkout)
            .or_else(|| reader.package_name(copy?))
    });
    if !solved.unanswered.is_empty() {
        for entry in lock.entries() {
            let repository = entry.repository_identity();
            let mut entry = entry.clone();
            entry
                .wants
                .retain(|want| !selection.contains_key(&(repository.clone(), want.clone())));
            if !entry.wants.is_empty() {
                entries.push(entry);
            }
        }
    }
    for (repository, error) in &solved.unanswered {
        let is_pinned = lock
            .entries()
            .iter()
            .any(|entry| entry.repository_identity() == *repository);
        let reason = error.message().lines().next().unwrap_or_default();
        warnings.push(if is_pinned {
            format!("'{repository}' is overridden here and keeps its old pin: {reason}")
        } else {
            format!(
                "'{repository}' is overridden here and has no pin in fol.lock, so `--locked` \
                 will not work without the override: {reason}"
            )
        });
    }
    let lockfile = PackageLockfile::new(merge_entries(entries));
    if !solved.unanswered.is_empty() {
        selection = lockfile.selection();
    }
    Ok((selection, lockfile))
}

/// Joins the entries for the same revision.
fn merge_entries(entries: Vec<PackageLockEntry>) -> Vec<PackageLockEntry> {
    let mut merged: Vec<PackageLockEntry> = Vec::new();
    for entry in entries {
        let same = merged.iter_mut().find(|known| {
            known.selected_revision == entry.selected_revision
                && known.repository_identity() == entry.repository_identity()
        });
        match same {
            Some(known) => known.wants.extend(entry.wants),
            None => merged.push(entry),
        }
    }
    merged
}

/// Solves the graph with the local overrides in it. It keeps to the committed
/// graph where the two agree.
fn solve_local_graph(
    reader: &mut GraphReader<'_>,
    committed: &RevisionSelection,
    before: &LockState,
    is_update: bool,
    config: &FrontendConfig,
) -> FrontendResult<RevisionSelection> {
    let known: BTreeSet<&String> = committed.keys().map(|(repository, _)| repository).collect();
    let mut pins: RevisionSelection = before.selection();
    pins.retain(|(repository, _), _| !known.contains(repository));
    pins.extend(committed.clone());
    let policy = |repository: &str| {
        if known.contains(&repository.to_string()) {
            PinPolicy::Keep
        } else if is_update {
            PinPolicy::Newest
        } else if config.refresh_fetch {
            PinPolicy::Refresh
        } else {
            PinPolicy::Keep
        }
    };
    let mut solving = SolvingGraph::new(
        reader,
        pins,
        &policy,
        &|_| false,
        fol_package::PackageGitFetchOptions {
            offline: config.offline_fetch,
            refresh: config.refresh_fetch,
        },
    );
    let selection = fol_package::solve_revisions(&mut solving)?.selection;
    reader.forget_reached();
    Ok(selection)
}

/// Checks that the lockfile answers each request of the graph and no other.
fn check_lock_covers_graph(
    reader: &mut GraphReader<'_>,
    selection: &RevisionSelection,
) -> FrontendResult<()> {
    let reached = reader.reach(selection)?;
    let mut asked = BTreeSet::new();
    for requirement in &reached.requirements {
        let key = (requirement.repository.clone(), requirement.request.clone());
        if !selection.contains_key(&key) {
            let address = reader
                .locator(&key.0)
                .map_or(key.0.as_str(), |locator| locator.raw.as_str());
            return Err(lock_mismatch_error(format!(
                "{} asks in its build.fol for '{address}' with '{}', which fol.lock does not pin",
                requirement.asked_by, requirement.request
            )));
        }
        asked.insert(key);
    }
    if let Some(error) = reached.unreadable.into_values().next() {
        return Err(error);
    }
    if let Some((repository, request)) = selection.keys().find(|key| !asked.contains(*key)) {
        return Err(lock_mismatch_error(format!(
            "fol.lock pins '{repository}' for '{request}', which no build.fol asks for"
        )));
    }
    Ok(())
}

/// Names the packages that are in the graph more than once, with who uses
/// which of them.
fn split_warnings(graph: &PackageGraph) -> Vec<String> {
    let mut copies: BTreeMap<&str, BTreeSet<usize>> = BTreeMap::new();
    for (index, package) in graph.packages.iter().enumerate() {
        if let PackageSource::Git { repository, .. } = &package.source {
            copies.entry(repository).or_default().insert(index);
        }
    }
    let mut warnings = Vec::new();
    for copies in copies.into_values().filter(|copies| copies.len() > 1) {
        let mut users = BTreeSet::new();
        let mut versions = BTreeSet::new();
        for index in &copies {
            let package = &graph.packages[*index];
            let label = package.label();
            let version = label.strip_prefix(&package.name).unwrap_or(&label).trim();
            versions.insert(version.to_string());
            for user in &graph.packages {
                if user.links.values().any(|linked| linked == index) {
                    let is_ambiguous = graph
                        .packages
                        .iter()
                        .filter(|other| other.name == user.name)
                        .count()
                        > 1;
                    let user = if is_ambiguous {
                        user.label()
                    } else {
                        user.name.clone()
                    };
                    users.insert(format!("{user} -> {version}"));
                }
            }
        }
        let Some(first) = copies.first() else {
            continue;
        };
        let name = &graph.packages[*first].name;
        let reason = if versions.len() == copies.len() {
            ""
        } else {
            ", with different packages below it"
        };
        let users: Vec<String> = users.into_iter().collect();
        warnings.push(format!(
            "dependency split ({name} split: {}{reason})",
            users.join(", ")
        ));
    }
    warnings
}

/// Tells about pinned revisions whose tag means another commit by now.
fn moved_tag_warnings(
    reader: &GraphReader<'_>,
    graph: &PackageGraph,
    git: &fol_package::PackageGitSourceSession,
) -> Vec<String> {
    let mut warnings = BTreeSet::new();
    for package in &graph.packages {
        let PackageSource::Git {
            repository,
            revision,
            tag: Some(tag),
        } = &package.source
        else {
            continue;
        };
        let Some(locator) = reader.locator(repository) else {
            continue;
        };
        let now = git.cached_tag_revision(locator, tag);
        if let Some(now) = now.filter(|now| now != revision) {
            let short = |revision: &str| revision.chars().take(12).collect::<String>();
            warnings.insert(format!(
                "fol.lock pins '{}' {tag} at {}, but the tag is at {} in the repository",
                package.name,
                short(revision),
                short(&now)
            ));
        }
    }
    warnings.into_iter().collect()
}

fn load_existing_lockfile(workspace: &FrontendWorkspace) -> FrontendResult<PackageLockfile> {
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
    resolution: &FetchResolution,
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

    let pinned = resolution.lockfile.entries.iter().filter_map(|entry| {
        let locator = fol_package::parse_package_locator(&entry.repository).ok()?;
        let path = fol_package::git_store_path(&git_store_root, &locator, &entry.selected_revision);
        Some(std::fs::canonicalize(&path).unwrap_or(path))
    });
    let packages = resolution.graph.packages.iter();
    let live_roots = pinned
        .chain(packages.map(|package| package.root.clone()))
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
