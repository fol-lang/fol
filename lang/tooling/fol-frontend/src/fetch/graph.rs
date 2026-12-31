//! Reads the package graph and turns it into the packages to build with.
//!
//! A package here is its source together with the packages its dependencies
//! stand for. Two dependents that agree on both share one package.

use super::overrides::{EffectiveDependency, Follows, RootOverrides};
use crate::{FrontendError, FrontendErrorKind, FrontendResult};
use fol_package::{
    DependencyBuildEvaluationMode, GitDependencyVersionSelector, PackageDependencySourceKind,
    PackageLocator, PackageMetadata, PinPolicy, ReachedRequirements, RevisionGraph,
    RevisionRequest, RevisionRequirement, RevisionSelection, SelectedRevision, SemverReq,
    SemverVersion,
};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

fn invalid(message: impl Into<String>) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

/// One request of a git dependency.
#[derive(Debug, Clone)]
pub(super) struct GitRequest {
    pub alias: String,
    pub repository: String,
    pub request: RevisionRequest,
    pub locator: PackageLocator,
    pub asked_by: String,
}

impl GitRequest {
    fn new(dependency: &EffectiveDependency, asked_by: &str) -> FrontendResult<Self> {
        let declaration = &dependency.declaration;
        let mut locator = fol_package::parse_package_locator(&declaration.target)?;
        let (Some(git), Some(repository)) =
            (locator.git.as_mut(), locator_identity(&declaration.target))
        else {
            return Err(invalid(format!(
                "git dependency '{}' must use a git repository target, got '{}'",
                declaration.alias, declaration.target
            )));
        };
        git.selector.hash = declaration.git_hash.clone();
        let request = match &declaration.git_version {
            None => RevisionRequest::Exact("default".to_string()),
            Some(GitDependencyVersionSelector::Semver(raw)) => {
                let requirement = SemverReq::parse(raw).ok_or_else(|| {
                    invalid(format!(
                        "git dependency '{}' has invalid semver requirement '{raw}'",
                        declaration.alias
                    ))
                })?;
                RevisionRequest::Version(requirement)
            }
            Some(place) => RevisionRequest::Exact(place.render()),
        };
        Ok(Self {
            alias: declaration.alias.clone(),
            repository,
            request,
            locator,
            asked_by: asked_by.to_string(),
        })
    }

    pub fn key(&self) -> (String, RevisionRequest) {
        (self.repository.clone(), self.request.clone())
    }
}

fn locator_identity(target: &str) -> Option<String> {
    fol_package::parse_package_locator(target)
        .ok()?
        .normalized_git_identity()
}

/// Where the checked-out revisions are.
pub(super) struct RevisionSources<'a> {
    pub git: &'a fol_package::PackageGitSourceSession,
    /// The copies of earlier fetches in the project's own store.
    pub copies: BTreeMap<(String, String), PathBuf>,
    pub strictness: Strictness,
    pub offline: bool,
    /// The revisions that were pinned but had to be checked out again.
    pub repaired: BTreeSet<PathBuf>,
}

impl RevisionSources<'_> {
    fn checkout(&mut self, request: &GitRequest, revision: &str) -> FrontendResult<PathBuf> {
        self.git
            .verify_selected_revision(&request.locator, revision)?;
        let checkout =
            fol_package::git_store_path(self.git.store_base_root(), &request.locator, revision);
        if checkout.is_dir() {
            if self.strictness == Strictness::Fetch
                && self.git.restore_checkout(&request.locator, revision)?
            {
                self.repaired.insert(checkout.clone());
            }
            return Ok(checkout);
        }
        let materialize = |offline: bool| {
            let options = fol_package::PackageGitFetchOptions {
                offline,
                refresh: false,
            };
            self.git
                .materialize_revision_with_options(&request.locator, revision, options)
        };
        let made = match materialize(true) {
            Ok(made) => made,
            Err(error) => {
                let key = (request.repository.clone(), revision.to_string());
                if let Some(copy) = self.copies.get(&key).filter(|copy| copy.is_dir()) {
                    return Ok(copy.clone());
                }
                if self.strictness == Strictness::Build {
                    return Err(invalid(format!(
                        "the pinned revision {revision} of '{}' is not on this machine",
                        request.locator.raw
                    ))
                    .with_note("run `fol pack fetch` to download the pinned packages"));
                }
                if self.offline {
                    return Err(error.into());
                }
                materialize(false)?
            }
        };
        self.repaired.insert(made.store_root.clone());
        Ok(made.store_root)
    }
}

/// A package on the way through the graph, and what its dependents changed
/// about the packages below it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Visit {
    root: PathBuf,
    /// The workspace member whose graph this is.
    member: PathBuf,
    /// `None` for that member itself.
    follows: Option<Follows>,
    /// The fetched package that local dependencies may not lead out of.
    confined_to: Option<PathBuf>,
    /// The repository that a failure here belongs to.
    repository: Option<String>,
}

enum EdgeSource {
    Directory { root: PathBuf, is_stored: bool },
    Git(Box<GitRequest>),
    Standard,
}

struct Edge {
    alias: String,
    kind: PackageDependencySourceKind,
    mode: DependencyBuildEvaluationMode,
    source: EdgeSource,
    follows: Follows,
    redirected: bool,
}

/// How a reader treats what is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Strictness {
    /// Everything must be there: a fetch.
    Fetch,
    /// What a build does not find is left to the compiler to report.
    Build,
}

pub(super) struct GraphReader<'a> {
    pub members: Vec<PathBuf>,
    pub overrides: &'a RootOverrides,
    pub with_workspace: bool,
    pub store_root: &'a Path,
    pub std_root: Option<PathBuf>,
    pub sources: RevisionSources<'a>,
    pub warnings: BTreeSet<String>,
    packages: BTreeMap<PathBuf, Rc<PackageMetadata>>,
    /// The version of each checked-out revision, for messages.
    labels: BTreeMap<PathBuf, String>,
    /// The address of each repository, a root package's before another's.
    locators: BTreeMap<String, (bool, PackageLocator)>,
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

pub(super) fn revision_label(selected: &SelectedRevision) -> String {
    selected
        .tag
        .clone()
        .unwrap_or_else(|| selected.revision.chars().take(12).collect())
}

impl<'a> GraphReader<'a> {
    pub fn new(
        members: Vec<PathBuf>,
        overrides: &'a RootOverrides,
        with_workspace: bool,
        store_root: &'a Path,
        std_root: Option<PathBuf>,
        sources: RevisionSources<'a>,
    ) -> Self {
        Self {
            members,
            overrides,
            with_workspace,
            store_root,
            std_root,
            sources,
            warnings: BTreeSet::new(),
            packages: BTreeMap::new(),
            labels: BTreeMap::new(),
            locators: BTreeMap::new(),
        }
    }

    fn metadata(&mut self, root: &Path) -> FrontendResult<Rc<PackageMetadata>> {
        if let Some(known) = self.packages.get(root) {
            return Ok(known.clone());
        }
        let build_path = root.join("build.fol");
        let metadata = Rc::new(fol_package::parse_package_metadata_from_build(&build_path)?);
        if self.sources.strictness == Strictness::Fetch {
            fol_package::parse_package_build(&build_path)?;
        }
        self.packages
            .insert(root.to_path_buf(), Rc::clone(&metadata));
        Ok(metadata)
    }

    pub fn package_name(&self, root: &Path) -> Option<String> {
        self.packages
            .get(&canonical(root))
            .map(|metadata| metadata.name.clone())
    }

    fn label(&self, root: &Path, name: &str) -> String {
        match self.labels.get(root) {
            Some(version) => format!("'{name}' {version}"),
            None => format!("'{name}'"),
        }
    }

    fn member_visits(&self) -> Vec<Visit> {
        self.members
            .iter()
            .map(|member| Visit {
                root: member.clone(),
                member: member.clone(),
                follows: None,
                confined_to: None,
                repository: None,
            })
            .collect()
    }

    /// The dependencies of a package, with everything applied that the root
    /// packages and the workspace say about them.
    fn edges(&mut self, visit: &Visit) -> FrontendResult<Vec<Edge>> {
        let is_root = visit.follows.is_none();
        let metadata = match self.metadata(&visit.root) {
            Ok(metadata) => metadata,
            Err(error) => {
                let is_fetched = visit.confined_to.is_some();
                if self.sources.strictness == Strictness::Build && !is_fetched {
                    return Ok(Vec::new());
                }
                return Err(error);
            }
        };
        if !is_root && !metadata.overrides.is_empty() {
            self.warnings.insert(format!(
                "ignored {} override_dep declaration(s) in transitive dependency '{}'",
                metadata.overrides.len(),
                metadata.name
            ));
        }
        let mut edges = Vec::new();
        for dependency in &metadata.dependencies {
            if !is_root && !dependency.follows.is_empty() {
                self.warnings.insert(format!(
                    "ignored follows on '{}' in transitive dependency '{}'",
                    dependency.alias, metadata.name
                ));
            }
            let effective = self.overrides.apply(
                &visit.member,
                visit.follows.as_ref(),
                &visit.root,
                dependency,
                self.with_workspace,
            )?;
            let Some(source) = self.edge_source(visit, &metadata.name, &effective)? else {
                continue;
            };
            edges.push(Edge {
                alias: effective.declaration.alias,
                kind: effective.declaration.source_kind,
                mode: effective.declaration.evaluation_mode,
                source,
                follows: effective.follows,
                redirected: effective.redirected,
            });
        }
        Ok(edges)
    }

    fn edge_source(
        &mut self,
        visit: &Visit,
        package: &str,
        dependency: &EffectiveDependency,
    ) -> FrontendResult<Option<EdgeSource>> {
        let declaration = &dependency.declaration;
        let alias = &declaration.alias;
        let builds = self.sources.strictness == Strictness::Build;
        Ok(Some(match declaration.source_kind {
            PackageDependencySourceKind::Local => {
                let root = dependency.base_dir.join(&declaration.target);
                if !dependency.redirected {
                    confine(visit, package, alias, &declaration.target, &root)?;
                }
                if !root.join("build.fol").is_file() {
                    if dependency.redirected {
                        return Err(invalid(format!(
                            "overridden local dependency '{alias}' target '{}' is missing build.fol",
                            root.display()
                        )));
                    }
                    if builds {
                        return Ok(None);
                    }
                }
                EdgeSource::Directory {
                    root,
                    is_stored: false,
                }
            }
            PackageDependencySourceKind::PackageStore => {
                let locator = fol_package::parse_package_locator(&declaration.target)?;
                if locator.git.is_some() {
                    return Err(invalid(format!(
                        "package dependency '{alias}' names the git address '{}'; use source \"git\"",
                        declaration.target
                    )));
                }
                let root = self
                    .store_root
                    .join(locator.path_segments.iter().collect::<PathBuf>());
                if !root.join("build.fol").is_file() {
                    if builds {
                        return Ok(None);
                    }
                    return Err(invalid(format!(
                        "the package '{alias}' is not in the store: '{}' has no build.fol",
                        root.display()
                    )));
                }
                EdgeSource::Directory {
                    root,
                    is_stored: true,
                }
            }
            PackageDependencySourceKind::Git => {
                let asked_by = self.label(&visit.root, package);
                let request = GitRequest::new(dependency, &asked_by)?;
                let candidate = (visit.follows.is_some(), request.locator.clone());
                let known = self
                    .locators
                    .entry(request.repository.clone())
                    .or_insert_with(|| candidate.clone());
                let rank = |(is_deep, locator): &(bool, PackageLocator)| {
                    let is_plain_http = locator.raw.contains("http://");
                    (*is_deep, is_plain_http, locator.raw.clone())
                };
                if rank(&candidate) < rank(known) {
                    *known = candidate;
                }
                EdgeSource::Git(Box::new(request))
            }
            PackageDependencySourceKind::Internal => {
                if declaration.target != "standard" {
                    return Err(invalid(format!(
                        "internal dependency '{alias}' must use target 'standard' (got '{}')",
                        declaration.target
                    )));
                }
                let std_root = self.std_root.as_deref();
                match std_root {
                    Some(std_root) if !std_root.join("build.fol").is_file() => {
                        return Err(super::missing_std_root(std_root));
                    }
                    None if builds => return Ok(None),
                    None => {
                        return Err(invalid(format!(
                            "internal dependency '{alias}' requires bundled std or an explicit --std-root <DIR> override"
                        )));
                    }
                    Some(_) => EdgeSource::Standard,
                }
            }
        }))
    }

    /// The package below `edge`. Git packages need their checked-out root.
    fn below(&mut self, visit: &Visit, edge: &Edge, checkout: Option<PathBuf>) -> Visit {
        let mut next = Visit {
            root: PathBuf::new(),
            member: visit.member.clone(),
            follows: Some(edge.follows.clone()),
            confined_to: visit.confined_to.clone(),
            repository: visit.repository.clone(),
        };
        match (&edge.source, checkout) {
            (EdgeSource::Git(request), Some(checkout)) => {
                next.root = canonical(&checkout);
                next.confined_to = Some(next.root.clone());
                next.repository = Some(request.repository.clone());
            }
            (EdgeSource::Directory { root, is_stored }, _) => {
                next.root = canonical(root);
                if *is_stored {
                    next.confined_to = Some(next.root.clone());
                } else if edge.redirected {
                    next.confined_to = None;
                    next.repository = None;
                }
            }
            (EdgeSource::Standard, _) => {
                next.root = self.std_root.as_deref().map(canonical).unwrap_or_default();
                next.confined_to = Some(next.root.clone());
            }
            (EdgeSource::Git(_), None) => unreachable!("a git package is read from its checkout"),
        }
        next
    }

    fn checkout(
        &mut self,
        request: &GitRequest,
        selected: &SelectedRevision,
    ) -> FrontendResult<PathBuf> {
        let checkout = self.sources.checkout(request, &selected.revision)?;
        self.labels
            .insert(canonical(&checkout), revision_label(selected));
        Ok(checkout)
    }

    /// Every request that the graph makes under `selection`.
    pub fn reach(
        &mut self,
        selection: &RevisionSelection,
    ) -> FrontendResult<ReachedRequirements<FrontendError>> {
        let mut requirements = BTreeSet::new();
        let mut unreadable = BTreeMap::new();
        let mut seen = BTreeSet::new();
        let mut queue = self.member_visits();
        while let Some(visit) = queue.pop() {
            if !seen.insert(visit.clone()) {
                continue;
            }
            let edges = match self.edges(&visit) {
                Ok(edges) => edges,
                Err(error) => {
                    let Some(repository) = visit.repository else {
                        return Err(error);
                    };
                    unreadable.entry(repository).or_insert(error);
                    continue;
                }
            };
            for edge in edges {
                let mut checkout = None;
                if let EdgeSource::Git(request) = &edge.source {
                    requirements.insert(RevisionRequirement {
                        repository: request.repository.clone(),
                        request: request.request.clone(),
                        asked_by: request.asked_by.clone(),
                    });
                    let Some(selected) = selection.get(&request.key()) else {
                        continue;
                    };
                    match self.checkout(request, selected) {
                        Ok(found) => checkout = Some(found),
                        Err(error) => {
                            unreadable
                                .entry(request.repository.clone())
                                .or_insert(error);
                            continue;
                        }
                    }
                }
                queue.push(self.below(&visit, &edge, checkout));
            }
        }
        Ok(ReachedRequirements {
            requirements,
            unreadable,
        })
    }

    /// Forgets the packages that only a rejected choice of versions reached.
    pub fn forget_reached(&mut self) {
        self.locators.clear();
        self.warnings.clear();
    }

    pub fn locator(&self, repository: &str) -> Option<&PackageLocator> {
        self.locators.get(repository).map(|(_, locator)| locator)
    }
}

/// Refuses a local dependency that leads out of the fetched package it is in.
fn confine(
    visit: &Visit,
    package: &str,
    alias: &str,
    target: &str,
    root: &Path,
) -> FrontendResult<()> {
    let Some(confined_to) = &visit.confined_to else {
        return Ok(());
    };
    if Path::new(target).is_absolute() {
        return Err(invalid(format!(
            "remote or store package '{package}' cannot declare absolute local dependency '{alias}' -> '{target}'"
        )));
    }
    let root = fol_package::plain_path(&canonical(root));
    if !root.starts_with(confined_to) {
        return Err(invalid(format!(
            "remote or store package '{package}' local dependency '{alias}' escapes package root '{}'",
            confined_to.display()
        )));
    }
    Ok(())
}

/// The graph while its revisions are being chosen.
pub(super) struct SolvingGraph<'r, 'a> {
    pub reader: &'r mut GraphReader<'a>,
    pub pins: RevisionSelection,
    pub policy: &'r dyn Fn(&str) -> PinPolicy,
    pub offline: bool,
    pub refresh: bool,
    /// The repositories whose failure does not matter.
    pub optional: &'r dyn Fn(&str) -> bool,
    synced: BTreeMap<String, PathBuf>,
}

impl<'r, 'a> SolvingGraph<'r, 'a> {
    pub fn new(
        reader: &'r mut GraphReader<'a>,
        pins: RevisionSelection,
        policy: &'r dyn Fn(&str) -> PinPolicy,
        optional: &'r dyn Fn(&str) -> bool,
        options: fol_package::PackageGitFetchOptions,
    ) -> Self {
        Self {
            reader,
            pins,
            policy,
            offline: options.offline,
            refresh: options.refresh,
            optional,
            synced: BTreeMap::new(),
        }
    }

    fn cached(&mut self, repository: &str) -> FrontendResult<(PackageLocator, PathBuf)> {
        let locator = self
            .reader
            .locator(repository)
            .cloned()
            .ok_or_else(|| invalid(format!("the repository '{repository}' has no address")))?;
        if let Some(cache_root) = self.synced.get(repository) {
            return Ok((locator, cache_root.clone()));
        }
        let options = fol_package::PackageGitFetchOptions {
            offline: self.offline,
            refresh: self.refresh,
        };
        let cache_root = self
            .reader
            .sources
            .git
            .sync_source_cache_with_options(&locator, options)?;
        self.synced
            .insert(repository.to_string(), cache_root.clone());
        Ok((locator, cache_root))
    }
}

impl RevisionGraph for SolvingGraph<'_, '_> {
    type Error = FrontendError;

    fn reach(
        &mut self,
        selection: &RevisionSelection,
    ) -> FrontendResult<ReachedRequirements<FrontendError>> {
        self.reader.reach(selection)
    }

    fn tags(&mut self, repository: &str) -> FrontendResult<Vec<String>> {
        let (locator, cache_root) = self.cached(repository)?;
        Ok(self.reader.sources.git.list_tags(&locator, &cache_root)?)
    }

    fn tag_revision(&mut self, repository: &str, tag: &str) -> FrontendResult<String> {
        let (locator, cache_root) = self.cached(repository)?;
        Ok(self
            .reader
            .sources
            .git
            .resolve_tag_revision(&locator, &cache_root, tag)?)
    }

    fn exact_revision(
        &mut self,
        repository: &str,
        place: &str,
    ) -> FrontendResult<SelectedRevision> {
        let (mut locator, cache_root) = self.cached(repository)?;
        locator.raw = format!("{}#{place}", locator.raw);
        let mut tag = None;
        if let Some(git) = locator.git.as_mut() {
            git.selector.hash = None;
            match place.split_once(':') {
                Some(("tag", name)) => {
                    tag = Some(name.to_string());
                    git.selector.tag = tag.clone();
                }
                Some(("branch", name)) => git.selector.branch = Some(name.to_string()),
                Some((_, revision)) => git.selector.rev = Some(revision.to_string()),
                None => {}
            }
        }
        let revision = self
            .reader
            .sources
            .git
            .resolve_revision(&locator, &cache_root)?;
        Ok(SelectedRevision { revision, tag })
    }

    fn pins(&self, repository: &str) -> Vec<(RevisionRequest, SelectedRevision)> {
        self.pins
            .iter()
            .filter(|((owner, _), _)| owner == repository)
            .map(|((_, request), selected)| (request.clone(), selected.clone()))
            .collect()
    }

    fn pin_policy(&self, repository: &str) -> PinPolicy {
        (self.policy)(repository)
    }

    fn is_optional(&self, repository: &str) -> bool {
        (self.optional)(repository)
    }

    fn repository_label(&self, repository: &str) -> String {
        self.reader
            .locator(repository)
            .map_or_else(|| repository.to_string(), |locator| locator.raw.clone())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PackageSource {
    /// A directory that is used where it is.
    Directory,
    Git {
        repository: String,
        revision: String,
        tag: Option<String>,
    },
    Standard,
}

/// A package together with the packages below it.
#[derive(Debug, Clone)]
pub(super) struct Package {
    pub source: PackageSource,
    pub root: PathBuf,
    pub name: String,
    pub is_member: bool,
    pub links: BTreeMap<String, usize>,
    /// Names the source and everything below it.
    pub closure: String,
}

impl Package {
    pub fn label(&self) -> String {
        match &self.source {
            PackageSource::Git { revision, tag, .. } => {
                let version = tag
                    .clone()
                    .unwrap_or_else(|| revision.chars().take(12).collect());
                format!("{} {version}", self.name)
            }
            _ => self.name.clone(),
        }
    }
}

/// One declared dependency, for the summary of a fetch.
#[derive(Debug, Clone)]
pub(super) struct DependencyUse {
    pub alias: String,
    pub root: PathBuf,
    pub kind: PackageDependencySourceKind,
    pub mode: DependencyBuildEvaluationMode,
}

#[derive(Debug, Default)]
pub(super) struct PackageGraph {
    pub packages: Vec<Package>,
    pub uses: Vec<DependencyUse>,
}

/// The one tag that names a revision: a version before another tag.
pub(super) fn preferred_tag<'t>(tags: impl Iterator<Item = &'t String>) -> Option<String> {
    tags.min_by_key(|tag| (SemverVersion::parse(tag).is_none(), *tag))
        .cloned()
}

type PackageKey = (PackageSource, PathBuf, Vec<(String, usize)>);

struct GraphBuilder<'r, 'a> {
    reader: &'r mut GraphReader<'a>,
    selection: &'r RevisionSelection,
    /// The error for a request without a revision, or `None` to leave it out.
    unanswered: &'r dyn Fn(&GitRequest) -> Option<FrontendError>,
    project_root: &'r Path,
    graph: PackageGraph,
    done: BTreeMap<Visit, usize>,
    known: BTreeMap<PackageKey, usize>,
    stack: Vec<(PathBuf, String)>,
}

impl GraphReader<'_> {
    /// The packages that the graph consists of under `selection`.
    pub fn build(
        &mut self,
        selection: &RevisionSelection,
        project_root: &Path,
        unanswered: &dyn Fn(&GitRequest) -> Option<FrontendError>,
    ) -> FrontendResult<PackageGraph> {
        let visits = self.member_visits();
        let mut builder = GraphBuilder {
            reader: self,
            selection,
            unanswered,
            project_root,
            graph: PackageGraph::default(),
            done: BTreeMap::new(),
            known: BTreeMap::new(),
            stack: Vec::new(),
        };
        for visit in visits {
            let index = builder.package(visit, PackageSource::Directory)?;
            builder.graph.packages[index].is_member = true;
        }
        Ok(builder.graph)
    }
}

impl GraphBuilder<'_, '_> {
    fn package(&mut self, visit: Visit, source: PackageSource) -> FrontendResult<usize> {
        if let Some(index) = self.done.get(&visit) {
            return Ok(*index);
        }
        let metadata = self.reader.metadata(&visit.root);
        let name = match &metadata {
            Ok(metadata) => metadata.name.clone(),
            Err(_) => visit
                .root
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default(),
        };
        let label = self.reader.label(&visit.root, &name);
        if self.stack.iter().any(|(root, _)| *root == visit.root) {
            let chain = self
                .stack
                .iter()
                .skip_while(|(root, _)| *root != visit.root)
                .map(|(_, label)| label.as_str())
                .chain([label.as_str()])
                .collect::<Vec<_>>()
                .join(" -> ");
            return Err(invalid(format!(
                "dependency cycle detected while resolving packages: {chain}"
            )));
        }
        self.stack.push((visit.root.clone(), label));
        let mut links = BTreeMap::new();
        for edge in self.reader.edges(&visit)? {
            let mut checkout = None;
            let mut below = PackageSource::Directory;
            match &edge.source {
                EdgeSource::Git(request) => {
                    let Some(selected) = self.selection.get(&request.key()) else {
                        match (self.unanswered)(request) {
                            Some(error) if edge.mode == DependencyBuildEvaluationMode::Eager => {
                                return Err(error)
                            }
                            _ => continue,
                        }
                    };
                    checkout = Some(self.reader.checkout(request, selected)?);
                    below = PackageSource::Git {
                        repository: request.repository.clone(),
                        revision: selected.revision.clone(),
                        tag: self.tag_of(&request.repository, &selected.revision),
                    };
                }
                EdgeSource::Standard => below = PackageSource::Standard,
                EdgeSource::Directory { .. } => {}
            }
            let shown = match &edge.source {
                EdgeSource::Directory { root, .. } => Some(root.clone()),
                _ => checkout.clone(),
            };
            let next = self.reader.below(&visit, &edge, checkout);
            self.graph.uses.push(DependencyUse {
                alias: edge.alias.clone(),
                root: shown.unwrap_or_else(|| next.root.clone()),
                kind: edge.kind,
                mode: edge.mode,
            });
            links.insert(edge.alias, self.package(next, below)?);
        }
        self.stack.pop();

        let key = (
            source.clone(),
            visit.root.clone(),
            links
                .iter()
                .map(|(alias, index)| (alias.clone(), *index))
                .collect::<Vec<_>>(),
        );
        let index = match self.known.get(&key) {
            Some(index) => *index,
            None => {
                let index = self.graph.packages.len();
                let closure = self.closure(&source, &visit.root, &links);
                self.graph.packages.push(Package {
                    source,
                    root: visit.root.clone(),
                    name,
                    is_member: false,
                    links,
                    closure,
                });
                self.known.insert(key, index);
                index
            }
        };
        self.done.insert(visit, index);
        Ok(index)
    }

    fn tag_of(&self, repository: &str, revision: &str) -> Option<String> {
        preferred_tag(
            self.selection
                .iter()
                .filter(|((owner, _), selected)| {
                    owner == repository && selected.revision == revision
                })
                .filter_map(|(_, selected)| selected.tag.as_ref()),
        )
    }

    fn closure(
        &self,
        source: &PackageSource,
        root: &Path,
        links: &BTreeMap<String, usize>,
    ) -> String {
        let own = match source {
            PackageSource::Git {
                repository,
                revision,
                ..
            } => format!("{repository} {revision}"),
            PackageSource::Standard => "standard".to_string(),
            PackageSource::Directory => root
                .strip_prefix(self.project_root)
                .unwrap_or(root)
                .to_string_lossy()
                .into_owned(),
        };
        let below = links.iter().flat_map(|(alias, index)| {
            [alias.as_str(), self.graph.packages[*index].closure.as_str()]
        });
        fol_package::stable_hash([own.as_str()].into_iter().chain(below))
    }
}
