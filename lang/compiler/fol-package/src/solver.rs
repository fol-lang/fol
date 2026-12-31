//! Chooses one revision for every git requirement of a package graph.
//!
//! Versions follow minimal version selection: inside one compatibility bucket
//! of a repository, everybody gets the lowest version that satisfies them all.
//! The graph is read in whole rounds, never edge by edge, so the answer does
//! not depend on the order of declarations. A failure counts only when the
//! package that causes it is still part of the graph at the end.

use crate::{PackageError, PackageErrorKind, SemverCompatBucket, SemverReq, SemverVersion};
use std::collections::{BTreeMap, BTreeSet};

/// What a dependent asks of a repository.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum RevisionRequest {
    /// Any version the requirement accepts.
    Version(SemverReq),
    /// One place in the repository: `tag:x`, `branch:x`, `commit:x` or
    /// `default`.
    Exact(String),
}

impl std::fmt::Display for RevisionRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Version(requirement) => requirement.fmt(f),
            Self::Exact(place) => f.write_str(place),
        }
    }
}

/// One request that the graph makes, and who makes it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct RevisionRequirement {
    pub repository: String,
    pub request: RevisionRequest,
    pub asked_by: String,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct SelectedRevision {
    pub revision: String,
    pub tag: Option<String>,
}

/// The revision chosen for each `(repository, request)`.
pub type RevisionSelection = BTreeMap<(String, RevisionRequest), SelectedRevision>;

/// How far the pinned revisions of a repository bind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PinPolicy {
    /// A pinned revision stays, and the repository is not asked for it.
    Keep,
    /// The repository is asked again: branches and tags move to where they
    /// point now, version requirements keep their version.
    Refresh,
    /// Version requirements move to the newest version they accept.
    Newest,
}

/// Everything that the present selection reaches.
pub struct ReachedRequirements<E> {
    pub requirements: BTreeSet<RevisionRequirement>,
    /// The packages that could not be read, by a stable name.
    pub unreadable: BTreeMap<String, E>,
}

/// A package graph whose git revisions are not known yet.
pub trait RevisionGraph {
    type Error: From<PackageError>;

    /// Reads the graph as far as `selection` answers its requests.
    fn reach(
        &mut self,
        selection: &RevisionSelection,
    ) -> Result<ReachedRequirements<Self::Error>, Self::Error>;

    /// Asks the repository for its tags.
    fn tags(&mut self, repository: &str) -> Result<Vec<String>, Self::Error>;

    /// The commit of a tag that `tags` returned.
    fn tag_revision(&mut self, repository: &str, tag: &str) -> Result<String, Self::Error>;

    /// The commit of a `RevisionRequest::Exact` place.
    fn exact_revision(
        &mut self,
        repository: &str,
        place: &str,
    ) -> Result<SelectedRevision, Self::Error>;

    /// The revisions chosen for this repository before.
    fn pins(&self, repository: &str) -> Vec<(RevisionRequest, SelectedRevision)>;

    fn pin_policy(&self, repository: &str) -> PinPolicy;

    /// True when nothing depends on this repository being readable.
    fn is_optional(&self, repository: &str) -> bool;

    /// The repository as a person wrote it.
    fn repository_label(&self, repository: &str) -> String;
}

pub struct SolvedRevisions<E> {
    pub selection: RevisionSelection,
    /// The optional repositories that gave no answer, and why.
    pub unanswered: BTreeMap<String, E>,
}

struct Repository<E> {
    /// The tag of every version, `v1.2.3` before `1.2.3`.
    versions: Result<BTreeMap<SemverVersion, String>, E>,
}

struct Solver<'g, G: RevisionGraph> {
    graph: &'g mut G,
    repositories: BTreeMap<String, Repository<G::Error>>,
    places: BTreeMap<(String, String), Result<SelectedRevision, G::Error>>,
    /// The highest version each bucket has had: a choice never goes back.
    floors: BTreeMap<(String, SemverCompatBucket), SemverVersion>,
    /// Set when the choices went in a circle: then `>=` also stays in a bucket
    /// that nothing else uses any more.
    is_sticky: bool,
}

/// Selects a revision for every request that the graph makes.
pub fn solve_revisions<G: RevisionGraph>(
    graph: &mut G,
) -> Result<SolvedRevisions<G::Error>, G::Error> {
    let mut solver = Solver {
        graph,
        repositories: BTreeMap::new(),
        places: BTreeMap::new(),
        floors: BTreeMap::new(),
        is_sticky: false,
    };
    let mut selection = RevisionSelection::new();
    let mut seen = BTreeSet::new();
    loop {
        let reached = solver.graph.reach(&selection)?;
        let (next, unknown) = solver.select(&reached.requirements)?;
        if next != selection {
            let state = (next.clone(), solver.floors.clone(), solver.answers());
            let is_circle = !seen.insert(state);
            if is_circle && solver.is_sticky {
                return Err(PackageError::new(
                    PackageErrorKind::InvalidInput,
                    "the version requirements of the dependencies contradict each other: \
                     every choice of versions asks for another one",
                )
                .into());
            }
            if is_circle {
                solver.is_sticky = true;
                seen.clear();
            }
            selection = next;
            continue;
        }
        if unknown.is_empty() {
            return solver.finish(selection, reached);
        }
        for requirement in unknown {
            solver.ask(&requirement);
        }
    }
}

impl<G: RevisionGraph> Solver<'_, G> {
    fn answers(&self) -> usize {
        self.repositories.len() + self.places.len()
    }

    /// Asks a repository for what the requirement needs.
    fn ask(&mut self, requirement: &RevisionRequirement) {
        let repository = &requirement.repository;
        match &requirement.request {
            RevisionRequest::Version(_) => {
                if !self.repositories.contains_key(repository) {
                    let versions = self.graph.tags(repository).map(|tags| tag_versions(&tags));
                    self.repositories
                        .insert(repository.clone(), Repository { versions });
                }
            }
            RevisionRequest::Exact(place) => {
                let key = (repository.clone(), place.clone());
                if !self.places.contains_key(&key) {
                    let answer = self.graph.exact_revision(repository, place);
                    self.places.insert(key, answer);
                }
            }
        }
    }

    /// The selection for these requirements, and the requirements that only
    /// the repository itself can answer.
    fn select(
        &mut self,
        requirements: &BTreeSet<RevisionRequirement>,
    ) -> Result<(RevisionSelection, Vec<RevisionRequirement>), G::Error> {
        let mut selection = RevisionSelection::new();
        let mut unknown = Vec::new();
        let mut versions: BTreeMap<&str, BTreeSet<SemverReq>> = BTreeMap::new();
        for requirement in requirements {
            let repository = &requirement.repository;
            match &requirement.request {
                RevisionRequest::Version(wanted) => {
                    versions.entry(repository).or_default().insert(*wanted);
                }
                RevisionRequest::Exact(place) => {
                    let key = (repository.clone(), requirement.request.clone());
                    if self.graph.pin_policy(repository) == PinPolicy::Keep {
                        let pinned = self.graph.pins(repository);
                        if let Some((_, pin)) =
                            pinned.into_iter().find(|(request, _)| *request == key.1)
                        {
                            selection.insert(key, pin);
                            continue;
                        }
                    }
                    match self.places.get(&(repository.clone(), place.clone())) {
                        Some(Ok(answer)) => {
                            selection.insert(key, answer.clone());
                        }
                        Some(Err(_)) => {}
                        None => unknown.push(requirement.clone()),
                    }
                }
            }
        }
        for (repository, wanted) in versions {
            let known = self.select_versions(repository, &wanted, &mut selection)?;
            if !known {
                unknown.extend(
                    requirements
                        .iter()
                        .find(|requirement| {
                            requirement.repository == repository
                                && matches!(requirement.request, RevisionRequest::Version(_))
                        })
                        .cloned(),
                );
            }
        }
        Ok((selection, unknown))
    }

    /// Selects the versions of one repository. False when its tags are needed
    /// first.
    fn select_versions(
        &mut self,
        repository: &str,
        wanted: &BTreeSet<SemverReq>,
        selection: &mut RevisionSelection,
    ) -> Result<bool, G::Error> {
        let policy = self.graph.pin_policy(repository);
        let pins: BTreeMap<SemverVersion, SelectedRevision> = self
            .graph
            .pins(repository)
            .into_iter()
            .filter(|(request, _)| matches!(request, RevisionRequest::Version(_)))
            .filter_map(|(_, pin)| {
                let version = SemverVersion::parse(pin.tag.as_deref()?)?;
                Some((version, pin))
            })
            .collect();
        let pinned: BTreeSet<SemverVersion> = pins.keys().copied().collect();
        let floors: BTreeMap<SemverCompatBucket, SemverVersion> = self
            .floors
            .iter()
            .filter(|((owner, _), _)| owner == repository)
            .map(|((_, bucket), version)| (*bucket, *version))
            .collect();
        let is_sticky = self.is_sticky;
        let choose = |candidates: &BTreeSet<SemverVersion>| {
            choose_versions(
                wanted,
                &Candidates {
                    versions: candidates,
                    pinned: &pinned,
                    floors: &floors,
                    newest: policy == PinPolicy::Newest,
                    is_sticky,
                },
            )
        };

        let chosen = match self.repositories.get(repository) {
            None => {
                let chosen = choose(&pinned);
                if policy != PinPolicy::Keep || chosen.len() < wanted.len() {
                    return Ok(false);
                }
                chosen
            }
            Some(Repository { versions: Err(_) }) if policy == PinPolicy::Keep => choose(&pinned),
            Some(Repository { versions: Err(_) }) => BTreeMap::new(),
            Some(Repository { versions: Ok(tags) }) => {
                let mut candidates: BTreeSet<SemverVersion> = tags.keys().copied().collect();
                if policy == PinPolicy::Keep {
                    candidates.extend(&pinned);
                }
                choose(&candidates)
            }
        };

        let tags = match self.repositories.get(repository) {
            Some(Repository { versions: Ok(tags) }) => tags.clone(),
            _ => BTreeMap::new(),
        };
        for (requirement, version) in chosen {
            let pin = pins.get(&version);
            let revision = match (pin, tags.get(&version)) {
                (Some(pin), tag) if policy == PinPolicy::Keep || tag.is_none() => pin.clone(),
                (_, Some(tag)) => SelectedRevision {
                    revision: self.graph.tag_revision(repository, tag)?,
                    tag: Some(tag.clone()),
                },
                (_, None) => continue,
            };
            let floor = self
                .floors
                .entry((repository.to_string(), version.compat_bucket()))
                .or_insert(version);
            *floor = (*floor).max(version);
            selection.insert(
                (
                    repository.to_string(),
                    RevisionRequest::Version(requirement),
                ),
                revision,
            );
        }
        Ok(true)
    }

    /// Checks that every reachable request has its answer.
    fn finish(
        mut self,
        selection: RevisionSelection,
        reached: ReachedRequirements<G::Error>,
    ) -> Result<SolvedRevisions<G::Error>, G::Error> {
        let mut unanswered = BTreeMap::new();
        for requirement in &reached.requirements {
            let repository = &requirement.repository;
            let key = (repository.clone(), requirement.request.clone());
            if selection.contains_key(&key) || unanswered.contains_key(repository) {
                continue;
            }
            let error = self.failure(requirement, &reached.requirements);
            if !self.graph.is_optional(repository) {
                return Err(error);
            }
            unanswered.insert(repository.clone(), error);
        }
        for (name, error) in reached.unreadable {
            if !self.graph.is_optional(&name) {
                return Err(error);
            }
            unanswered.entry(name).or_insert(error);
        }
        Ok(SolvedRevisions {
            selection,
            unanswered,
        })
    }

    /// Why this requirement has no answer.
    fn failure(
        &mut self,
        requirement: &RevisionRequirement,
        requirements: &BTreeSet<RevisionRequirement>,
    ) -> G::Error {
        let repository = &requirement.repository;
        let wanted = match &requirement.request {
            RevisionRequest::Exact(place) => {
                let key = (repository.clone(), place.clone());
                if let Some(Err(error)) = self.places.remove(&key) {
                    return error;
                }
                return PackageError::new(
                    PackageErrorKind::Internal,
                    format!("'{place}' of '{repository}' was never looked up"),
                )
                .into();
            }
            RevisionRequest::Version(wanted) => *wanted,
        };
        let versions = match self.repositories.remove(repository) {
            Some(Repository {
                versions: Err(error),
            }) => return error,
            Some(Repository {
                versions: Ok(versions),
            }) => versions,
            None => BTreeMap::new(),
        };
        let mut askers: BTreeMap<SemverReq, BTreeSet<&str>> = BTreeMap::new();
        for other in requirements {
            if let RevisionRequest::Version(asked) = other.request {
                let conflicts = asked == wanted
                    || asked.compat_bucket() == wanted.compat_bucket()
                    || matches!(wanted, SemverReq::Gte(_));
                if other.repository == *repository && conflicts {
                    askers.entry(asked).or_default().insert(&other.asked_by);
                }
            }
        }
        let asked = askers
            .iter()
            .map(|(asked, names)| {
                let names = names.iter().copied().collect::<Vec<_>>().join(", ");
                format!("'{asked}' (asked by {names})")
            })
            .collect::<Vec<_>>()
            .join(" and ");
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "no version of '{}' satisfies {asked}; {}",
                self.graph.repository_label(repository),
                describe_versions(&versions)
            ),
        )
        .into()
    }
}

fn describe_versions(versions: &BTreeMap<SemverVersion, String>) -> String {
    const SHOWN: usize = 8;
    if versions.is_empty() {
        return "the repository has no version tags such as 'v1.2.3'".to_string();
    }
    let newest = versions
        .values()
        .rev()
        .take(SHOWN)
        .cloned()
        .collect::<Vec<_>>()
        .join(", ");
    let hidden = versions.len().saturating_sub(SHOWN);
    if hidden == 0 {
        format!("it has {newest}")
    } else {
        format!("it has {newest} and {hidden} older")
    }
}

fn tag_versions(tags: &[String]) -> BTreeMap<SemverVersion, String> {
    let mut sorted: Vec<&String> = tags.iter().collect();
    sorted.sort_by_key(|tag| (!tag.starts_with('v'), tag.as_str()));
    let mut versions = BTreeMap::new();
    for tag in sorted {
        if let Some(version) = SemverVersion::parse(tag) {
            versions.entry(version).or_insert_with(|| tag.clone());
        }
    }
    versions
}

struct Candidates<'a> {
    versions: &'a BTreeSet<SemverVersion>,
    pinned: &'a BTreeSet<SemverVersion>,
    floors: &'a BTreeMap<SemverCompatBucket, SemverVersion>,
    newest: bool,
    is_sticky: bool,
}

impl Candidates<'_> {
    /// The version for requirements that must agree, inside `bucket` if there
    /// is one: pinned before lowest, and not below the bucket's floor if that
    /// can be helped.
    fn pick(
        &self,
        wanted: &BTreeSet<SemverReq>,
        bucket: Option<SemverCompatBucket>,
    ) -> Option<SemverVersion> {
        let fitting: Vec<SemverVersion> = self
            .versions
            .iter()
            .copied()
            .filter(|version| bucket.is_none_or(|bucket| version.compat_bucket() == bucket))
            .filter(|version| wanted.iter().all(|req| req.matches(*version)))
            .collect();
        if self.newest {
            return fitting.last().copied();
        }
        let above_floor: Vec<SemverVersion> = fitting
            .iter()
            .copied()
            .filter(|version| {
                self.floors
                    .get(&version.compat_bucket())
                    .is_none_or(|floor| version >= floor)
            })
            .collect();
        let usable = if above_floor.is_empty() {
            fitting
        } else {
            above_floor
        };
        usable
            .iter()
            .find(|version| self.pinned.contains(version))
            .or_else(|| usable.first())
            .copied()
    }
}

/// Selects a version for each requirement on one repository, one version per
/// compatibility bucket. `>=` has no upper bound, so it joins the lowest bucket
/// in use that can satisfy it, and opens one of its own only without such a
/// bucket. A requirement without an answer is left out.
fn choose_versions(
    wanted: &BTreeSet<SemverReq>,
    candidates: &Candidates<'_>,
) -> BTreeMap<SemverReq, SemverVersion> {
    let mut buckets: BTreeMap<SemverCompatBucket, BTreeSet<SemverReq>> = candidates
        .floors
        .keys()
        .filter(|_| candidates.is_sticky)
        .map(|bucket| (*bucket, BTreeSet::new()))
        .collect();
    let mut open_ended = BTreeSet::new();
    for requirement in wanted {
        if matches!(requirement, SemverReq::Gte(_)) {
            open_ended.insert(*requirement);
        } else {
            buckets
                .entry(requirement.compat_bucket())
                .or_default()
                .insert(*requirement);
        }
    }

    let mut homeless = BTreeSet::new();
    for requirement in open_ended {
        let home = buckets.iter_mut().find_map(|(bucket, members)| {
            let mut joined = members.clone();
            joined.insert(requirement);
            candidates
                .pick(&joined, Some(*bucket))
                .is_some()
                .then_some((members, joined))
        });
        match home {
            Some((members, joined)) => *members = joined,
            None => {
                homeless.insert(requirement);
            }
        }
    }

    let mut chosen = BTreeMap::new();
    let mut used = BTreeSet::new();
    for (bucket, members) in &buckets {
        if members.is_empty() {
            continue;
        }
        used.insert(*bucket);
        if let Some(version) = candidates.pick(members, Some(*bucket)) {
            chosen.extend(members.iter().map(|requirement| (*requirement, version)));
        }
    }
    if let Some(version) = candidates.pick(&homeless, None) {
        if !homeless.is_empty() && !used.contains(&version.compat_bucket()) {
            chosen.extend(homeless.iter().map(|requirement| (*requirement, version)));
        }
    }
    chosen
}

#[cfg(test)]
mod tests;
