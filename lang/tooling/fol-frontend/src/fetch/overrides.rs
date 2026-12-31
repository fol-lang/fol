//! What the root packages and the workspace say about dependencies below them.

use crate::{FrontendConfig, FrontendError, FrontendResult, FrontendWorkspace};
use fol_package::{PackageDependencyDecl, PackageDependencySourceKind};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
struct OverrideRule {
    base_dir: PathBuf,
    source_kind: PackageDependencySourceKind,
    target: String,
    git_version: Option<fol_package::GitDependencyVersionSelector>,
    git_hash: Option<String>,
    /// The target that the rule replaces, as it is written.
    declared: String,
}

#[derive(Debug, Default)]
struct OverrideTable {
    by_exact: BTreeMap<String, OverrideRule>,
    by_repository: BTreeMap<String, OverrideRule>,
}

impl OverrideTable {
    fn insert(&mut self, rule: OverrideRule) {
        let declared = rule.declared.clone();
        let mut repositories = BTreeSet::new();
        if let Ok(locator) = fol_package::parse_package_locator(&declared) {
            repositories.extend(locator.normalized_git_identity());
        }
        let normalized = fol_package::normalize_git_repository_identity(&declared);
        if !normalized.is_empty() {
            repositories.insert(normalized);
        }
        if !repositories.is_empty() {
            self.by_exact.retain(|existing, _| {
                let normalized = fol_package::normalize_git_repository_identity(existing);
                *existing != declared && !repositories.contains(&normalized)
            });
            for repository in repositories {
                self.by_repository.insert(repository, rule.clone());
            }
        }
        self.by_exact.insert(declared, rule);
    }

    fn get(&self, dependency: &PackageDependencyDecl) -> Option<&OverrideRule> {
        if dependency.source_kind == PackageDependencySourceKind::Git {
            let repository = fol_package::normalize_git_repository_identity(&dependency.target);
            if let Some(found) = self.by_repository.get(&repository) {
                return Some(found);
            }
        }
        self.by_exact.get(&dependency.target)
    }

    fn declared(&self) -> impl Iterator<Item = &String> {
        self.by_exact.keys()
    }
}

/// Where a dependency name leads that a root package redirects.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct Follow {
    /// The alias in the root package.
    target: String,
    /// The root dependency with the `follows` entry.
    declared_on: String,
}

pub(super) type Follows = BTreeMap<String, Follow>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
enum Usage {
    Workspace(String),
    Member(PathBuf, String),
    Follows(PathBuf, String, String),
}

/// A dependency after the root packages had their say.
pub(super) struct EffectiveDependency {
    pub declaration: PackageDependencyDecl,
    /// What a relative local target starts from.
    pub base_dir: PathBuf,
    pub follows: Follows,
    /// True when a root package or the workspace chose the source.
    pub redirected: bool,
}

struct Member {
    name: String,
    dependencies: BTreeMap<String, PackageDependencyDecl>,
    overrides: OverrideTable,
}

#[derive(Default)]
pub(super) struct RootOverrides {
    workspace: OverrideTable,
    /// The workspace overrides as target and directory.
    pub workspace_rules: Vec<(String, PathBuf)>,
    members: BTreeMap<PathBuf, Member>,
    used: RefCell<BTreeSet<Usage>>,
}

fn canonical(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

impl RootOverrides {
    /// Reads the build files of the members and, unless the lockfile alone
    /// decides, the overrides of the workspace files.
    pub fn collect(workspace: &FrontendWorkspace, config: &FrontendConfig) -> FrontendResult<Self> {
        let mut collected = Self::default();
        for member in &workspace.members {
            let root = canonical(&member.root);
            let build_path = root.join("build.fol");
            if !build_path.is_file() {
                continue;
            }
            let metadata = match fol_package::parse_package_metadata_from_build(&build_path) {
                Ok(metadata) => metadata,
                Err(error) => {
                    let declares = std::fs::read_to_string(&build_path)
                        .is_ok_and(|text| text.contains(".meta(") || text.contains("override_dep"));
                    if declares {
                        return Err(FrontendError::from(error));
                    }
                    continue;
                }
            };
            let mut overrides = OverrideTable::default();
            for rule in metadata.overrides {
                overrides.insert(OverrideRule {
                    base_dir: root.clone(),
                    source_kind: rule.source_kind,
                    target: rule.target,
                    git_version: rule.git_version,
                    git_hash: rule.git_hash,
                    declared: rule.match_target,
                });
            }
            let member = Member {
                name: metadata.name,
                dependencies: metadata
                    .dependencies
                    .into_iter()
                    .map(|dependency| (dependency.alias.clone(), dependency))
                    .collect(),
                overrides,
            };
            collected.members.insert(root, member);
        }
        if !config.locked_fetch {
            for (declared, local_path) in crate::workspace::load_workspace_overrides(workspace)? {
                collected.workspace.insert(OverrideRule {
                    base_dir: workspace.root.root.clone(),
                    source_kind: PackageDependencySourceKind::Local,
                    target: local_path.to_string_lossy().to_string(),
                    git_version: None,
                    git_hash: None,
                    declared: declared.clone(),
                });
                collected.workspace_rules.push((declared, local_path));
            }
        }
        Ok(collected)
    }

    /// True when a workspace override stands in for this repository.
    pub fn replaces_repository(&self, repository: &str) -> bool {
        self.workspace.by_repository.contains_key(repository)
    }

    /// The repositories that a name can mean: the alias of a root dependency.
    pub fn repository_of_alias(&self, alias: &str) -> impl Iterator<Item = String> + '_ {
        let alias = alias.to_string();
        self.members.values().filter_map(move |member| {
            let dependency = member.dependencies.get(&alias)?;
            (dependency.source_kind == PackageDependencySourceKind::Git)
                .then(|| fol_package::normalize_git_repository_identity(&dependency.target))
        })
    }

    /// What `dependency` of the package at `package_root` stands for. `member`
    /// is the root package whose graph this is, and `follows` is `None` for the
    /// dependencies of that package itself.
    pub fn apply(
        &self,
        member: &Path,
        follows: Option<&Follows>,
        package_root: &Path,
        dependency: &PackageDependencyDecl,
        with_workspace: bool,
    ) -> FrontendResult<EffectiveDependency> {
        let forward = |dependency: &PackageDependencyDecl| -> Follows {
            let follow = |target: &String| Follow {
                target: target.clone(),
                declared_on: dependency.alias.clone(),
            };
            dependency
                .follows
                .iter()
                .map(|(name, target)| (name.clone(), follow(target)))
                .collect()
        };
        let mut effective = EffectiveDependency {
            declaration: dependency.clone(),
            base_dir: package_root.to_path_buf(),
            follows: follows.cloned().unwrap_or_else(|| forward(dependency)),
            redirected: false,
        };
        let owner = self.members.get(member);
        if let Some(follow) = follows.and_then(|follows| follows.get(&dependency.alias)) {
            let Some(root) = owner.and_then(|owner| owner.dependencies.get(&follow.target)) else {
                return Err(FrontendError::new(
                    crate::FrontendErrorKind::InvalidInput,
                    format!(
                        "follows target '{}' for dependency '{}' is not declared in root build.fol",
                        follow.target, dependency.alias
                    ),
                ));
            };
            self.used.borrow_mut().insert(Usage::Follows(
                member.to_path_buf(),
                follow.declared_on.clone(),
                dependency.alias.clone(),
            ));
            effective.base_dir = member.to_path_buf();
            effective.follows = forward(root);
            effective.redirected = true;
            effective.declaration.source_kind = root.source_kind;
            effective.declaration.target = root.target.clone();
            effective.declaration.git_version = root.git_version.clone();
            effective.declaration.git_hash = root.git_hash.clone();
        }

        let from_workspace = with_workspace
            .then(|| self.workspace.get(&effective.declaration))
            .flatten()
            .map(|rule| (rule, Usage::Workspace(rule.declared.clone())));
        let rule = from_workspace.or_else(|| {
            let rule = owner?.overrides.get(&effective.declaration)?;
            let usage = Usage::Member(member.to_path_buf(), rule.declared.clone());
            Some((rule, usage))
        });
        if let Some((rule, usage)) = rule {
            self.used.borrow_mut().insert(usage);
            effective.base_dir = rule.base_dir.clone();
            effective.redirected = true;
            effective.declaration.source_kind = rule.source_kind;
            effective.declaration.target = rule.target.clone();
            effective.declaration.git_version = rule.git_version.clone();
            effective.declaration.git_hash = rule.git_hash.clone();
        }
        Ok(effective)
    }

    /// The entries that no dependency of the read graphs matched.
    pub fn unused(&self) -> Vec<String> {
        let used = self.used.borrow();
        let mut unused = Vec::new();
        for (root, member) in &self.members {
            for declared in member.overrides.declared() {
                if !used.contains(&Usage::Member(root.clone(), declared.clone())) {
                    unused.push(format!(
                        "override_dep for '{declared}' in '{}' matches no dependency",
                        member.name
                    ));
                }
            }
            for (alias, dependency) in &member.dependencies {
                for name in dependency.follows.keys() {
                    let usage = Usage::Follows(root.clone(), alias.clone(), name.clone());
                    if !used.contains(&usage) {
                        unused.push(format!(
                            "follows '{name}' on '{alias}' in '{}' matches no dependency below it",
                            member.name
                        ));
                    }
                }
            }
        }
        for declared in self.workspace.declared() {
            if !used.contains(&Usage::Workspace(declared.clone())) {
                unused.push(format!(
                    "workspace override for '{declared}' matches no dependency"
                ));
            }
        }
        unused
    }
}
