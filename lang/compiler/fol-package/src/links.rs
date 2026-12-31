//! Which package each dependency of each package stands for.
//!
//! A fetch or a build writes `<store>/.links`. Everything that needs the root
//! of a dependency asks here first, so that two packages with the same name or
//! two dependencies with the same alias never mix.

use crate::{
    is_unsafe_path_segment, PackageDependencyDecl, PackageDependencySourceKind, PackageError,
    PackageErrorKind,
};
use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};

/// Inside a store, the file that connects dependencies to packages.
pub const STORE_LINKS_FILE: &str = ".links";
/// Inside a store, one directory for each fetched package.
pub const STORE_PACKAGES_DIR: &str = ".packages";
const LINKS_VERSION: &str = "version: 1";

/// One package of the graph.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LinkedPackage {
    pub root: PathBuf,
    pub name: String,
    /// True for a package of the workspace itself.
    pub is_member: bool,
    /// The repository identity and commit of a git package.
    pub git: Option<(String, String)>,
    pub links: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StoreLinks {
    /// Names the local overrides that the second lockfile was made for.
    pub overrides: Option<String>,
    /// The `<store>/<alias>` entries that point at packages.
    pub aliases: Vec<String>,
    pub packages: Vec<LinkedPackage>,
}

/// What the links say about one dependency.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkLookup {
    Package(PathBuf),
    /// The dependent is known, but it has no such dependency in the store.
    Missing,
    /// The links do not know the dependent.
    UnknownDependent,
}

/// Where a declared dependency was found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DependencyRoot {
    pub root: PathBuf,
    /// True when it is the declared path itself and not an entry of the store.
    pub is_declared_path: bool,
}

impl StoreLinks {
    /// Reads the links of a store. A store without them, or with links that
    /// this build does not understand, has none.
    pub fn read(store_root: &Path) -> Option<Self> {
        let raw = std::fs::read_to_string(store_root.join(STORE_LINKS_FILE)).ok()?;
        let mut lines = raw.lines();
        if lines.next()? != LINKS_VERSION {
            return None;
        }
        let store_root = canonical(store_root);
        let place = |text: &str| plain_path(&store_root.join(text));
        let mut found = Self::default();
        for line in lines {
            if let Some(root) = line.strip_prefix("- package: ") {
                let root = place(root);
                found.packages.push(LinkedPackage {
                    root: canonical(&root),
                    ..LinkedPackage::default()
                });
                continue;
            }
            let (field, value) = line.trim_start().split_once(": ")?;
            match (field, found.packages.last_mut()) {
                ("overrides", None) => found.overrides = Some(value.to_string()),
                ("alias", None) => found.aliases.push(value.to_string()),
                ("name", Some(package)) => package.name = value.to_string(),
                ("member", Some(package)) => package.is_member = value == "yes",
                ("git", Some(package)) => {
                    let (repository, revision) = value.rsplit_once(' ')?;
                    package.git = Some((repository.to_string(), revision.to_string()));
                }
                ("link", Some(package)) => {
                    let (alias, root) = value.split_once(' ')?;
                    package.links.insert(alias.to_string(), place(root));
                }
                _ => return None,
            }
        }
        Some(found)
    }

    /// The text of the links file. Paths inside `project_root` are written
    /// relative to the store, so a project can move.
    pub fn render(&self, store_root: &Path, project_root: &Path) -> Result<String, PackageError> {
        let mut text = format!("{LINKS_VERSION}\n");
        let mut field = |indent: &str, name: &str, value: &str| {
            if value.contains(['\n', '\r']) {
                return Err(PackageError::new(
                    PackageErrorKind::InvalidInput,
                    format!("the path '{}' contains a line break", value.escape_debug()),
                ));
            }
            text.push_str(&format!("{indent}{name}: {value}\n"));
            Ok(())
        };
        let place = |path: &Path| written_path(store_root, project_root, path);
        if let Some(overrides) = &self.overrides {
            field("", "overrides", overrides)?;
        }
        for alias in &self.aliases {
            field("", "alias", alias)?;
        }
        for package in &self.packages {
            field("- ", "package", &place(&package.root)?)?;
            field("  ", "name", &package.name)?;
            if package.is_member {
                field("  ", "member", "yes")?;
            }
            if let Some((repository, revision)) = &package.git {
                field("  ", "git", &format!("{repository} {revision}"))?;
            }
            for (alias, root) in &package.links {
                field("  ", "link", &format!("{alias} {}", place(root)?))?;
            }
        }
        Ok(text)
    }

    /// The package that `alias` stands for in the package at `root`. A copy of
    /// a workspace member, as an editor makes, is known by its name.
    pub fn lookup(&self, root: &Path, name: Option<&str>, alias: &str) -> LinkLookup {
        let root = canonical(root);
        let dependent = self
            .packages
            .iter()
            .find(|package| package.root == root)
            .or_else(|| {
                let mut members = self
                    .packages
                    .iter()
                    .filter(|package| package.is_member && Some(package.name.as_str()) == name);
                members.next().filter(|_| members.next().is_none())
            });
        match dependent {
            None => LinkLookup::UnknownDependent,
            Some(package) => match package.links.get(alias) {
                Some(root) if root.is_dir() => LinkLookup::Package(root.clone()),
                _ => LinkLookup::Missing,
            },
        }
    }
}

/// The root of a dependency that the package at `package_root` declares, or
/// `None` when it is not there. The standard library may be missing here
/// although the toolchain has it.
pub fn declared_dependency_root(
    store_root: Option<&Path>,
    links: Option<&StoreLinks>,
    package_root: &Path,
    package_name: Option<&str>,
    dependency: &PackageDependencyDecl,
) -> Option<DependencyRoot> {
    let lookup = links.map_or(LinkLookup::UnknownDependent, |links| {
        links.lookup(package_root, package_name, &dependency.alias)
    });
    let in_store = |root: PathBuf| {
        root.join("build.fol").is_file().then_some(DependencyRoot {
            root,
            is_declared_path: false,
        })
    };
    if let LinkLookup::Package(root) = lookup {
        return in_store(root);
    }
    let slot = || {
        let store_root = store_root.filter(|_| lookup == LinkLookup::UnknownDependent)?;
        let alias = Some(&dependency.alias).filter(|alias| !is_unsafe_path_segment(alias))?;
        in_store(store_root.join(alias))
    };
    match dependency.source_kind {
        PackageDependencySourceKind::Local => {
            let declared = || {
                let root = package_root.join(&dependency.target);
                root.join("build.fol").is_file().then_some(DependencyRoot {
                    root,
                    is_declared_path: true,
                })
            };
            let is_stored = store_root.is_some_and(|store_root| {
                canonical(package_root).starts_with(canonical(store_root))
            });
            if is_stored {
                slot().or_else(declared)
            } else {
                declared().or_else(slot)
            }
        }
        PackageDependencySourceKind::PackageStore => {
            let mut segments = dependency.target.split('/');
            let named = store_root
                .filter(|_| !segments.any(|part| part.is_empty() || is_unsafe_path_segment(part)))
                .and_then(|store_root| in_store(store_root.join(&dependency.target)));
            named.or_else(slot)
        }
        PackageDependencySourceKind::Git | PackageDependencySourceKind::Internal => slot(),
    }
}

fn canonical(path: &Path) -> PathBuf {
    let is_here = path.as_os_str().is_empty();
    let path = if is_here { Path::new(".") } else { path };
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// `path` as the links file has it.
fn written_path(
    store_root: &Path,
    project_root: &Path,
    path: &Path,
) -> Result<String, PackageError> {
    let shown = if path.starts_with(project_root) && store_root.starts_with(project_root) {
        let shared = store_root
            .components()
            .zip(path.components())
            .take_while(|(left, right)| left == right)
            .count();
        let up = store_root.components().skip(shared).map(|_| "..");
        up.map(PathBuf::from)
            .chain(
                path.components()
                    .skip(shared)
                    .map(|part| PathBuf::from(part.as_os_str())),
            )
            .collect()
    } else {
        path.to_path_buf()
    };
    let text = shown.to_str().ok_or_else(|| {
        PackageError::new(
            PackageErrorKind::InvalidInput,
            format!("the path '{}' is not valid UTF-8", path.display()),
        )
    })?;
    Ok(if text.is_empty() { "." } else { text }.to_string())
}

/// `path` without its `.` and `..` parts.
pub fn plain_path(path: &Path) -> PathBuf {
    let mut plain = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                plain.pop();
            }
            part => plain.push(part),
        }
    }
    plain
}

#[cfg(test)]
mod tests {
    use super::{declared_dependency_root, LinkLookup, LinkedPackage, StoreLinks};
    use crate::{PackageDependencyDecl, PackageDependencySourceKind};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn package(root: &Path) -> PathBuf {
        std::fs::create_dir_all(root).unwrap();
        std::fs::write(root.join("build.fol"), "").unwrap();
        root.canonicalize().unwrap()
    }

    fn dependency(source_kind: PackageDependencySourceKind, target: &str) -> PackageDependencyDecl {
        PackageDependencyDecl {
            alias: "leaf".to_string(),
            source_kind,
            target: target.to_string(),
            evaluation_mode: fol_build::DependencyBuildEvaluationMode::Eager,
            git_version: None,
            git_hash: None,
            follows: BTreeMap::new(),
        }
    }

    #[test]
    fn links_survive_a_move_of_the_project_and_know_a_copied_member() {
        let root = fol_testkit::TempFixture::new("fol_links_move");
        let project = root.join("project");
        let app = package(&project.join("app"));
        let store = project.canonicalize().unwrap().join(".fol/pkg");
        let leaf = package(&store.join(".packages/leaf 1"));
        let outside = package(&root.join("outside"));
        let links = StoreLinks {
            overrides: Some("abc".to_string()),
            aliases: vec!["leaf".to_string()],
            packages: vec![
                LinkedPackage {
                    root: app.clone(),
                    name: "app".to_string(),
                    is_member: true,
                    git: None,
                    links: BTreeMap::from([
                        ("leaf".to_string(), leaf.clone()),
                        ("other".to_string(), outside.clone()),
                    ]),
                },
                LinkedPackage {
                    root: leaf,
                    name: "leaf".to_string(),
                    git: Some(("host/leaf".to_string(), "f00".to_string())),
                    ..LinkedPackage::default()
                },
            ],
        };
        let text = links
            .render(&store, &project.canonicalize().unwrap())
            .unwrap();
        assert!(text.contains("- package: ../../app\n"), "{text}");
        assert!(text.contains("  link: leaf .packages/leaf 1\n"), "{text}");
        assert!(text.contains(outside.to_str().unwrap()));
        std::fs::write(store.join(".links"), &text).unwrap();
        assert_eq!(StoreLinks::read(&store), Some(links));

        let moved = root.join("moved");
        std::fs::rename(&project, &moved).unwrap();
        let store = moved.canonicalize().unwrap().join(".fol/pkg");
        let links = StoreLinks::read(&store).unwrap();
        let expected = LinkLookup::Package(store.join(".packages/leaf 1"));
        assert_eq!(links.lookup(&moved.join("app"), None, "leaf"), expected);
        let copy = package(&root.join("copy"));
        assert_eq!(links.lookup(&copy, Some("app"), "leaf"), expected);
        assert_eq!(links.lookup(&copy, Some("app"), "no"), LinkLookup::Missing);
        assert_eq!(
            links.lookup(&copy, Some("leaf"), "x"),
            LinkLookup::UnknownDependent
        );
    }

    #[test]
    fn a_linked_dependent_never_falls_back_to_the_alias_of_another() {
        let root = fol_testkit::TempFixture::new("fol_links_fallback");
        let app = package(&root.join("app"));
        let store = root.join("store");
        let slot = store.join("leaf");
        package(&slot);
        let git = dependency(PackageDependencySourceKind::Git, "git+file:///x/y");
        let unlinked = declared_dependency_root(Some(&store), None, &app, None, &git).unwrap();
        assert_eq!(unlinked.root, slot);
        let links = StoreLinks {
            packages: vec![LinkedPackage {
                root: app.clone(),
                ..LinkedPackage::default()
            }],
            ..StoreLinks::default()
        };
        assert_eq!(
            declared_dependency_root(Some(&store), Some(&links), &app, None, &git),
            None
        );
    }

    #[test]
    fn a_local_dependency_is_its_declared_path_before_a_store_entry() {
        let root = fol_testkit::TempFixture::new("fol_links_local");
        let app = package(&root.join("app"));
        package(&root.join("sibling"));
        let store = root.join("store");
        package(&store.join("leaf"));
        let local = dependency(PackageDependencySourceKind::Local, "../sibling");
        let found = declared_dependency_root(Some(&store), None, &app, None, &local).unwrap();
        assert!(found.is_declared_path);
        let stored = package(&store.join("app"));
        let found = declared_dependency_root(Some(&store), None, &stored, None, &local).unwrap();
        assert_eq!(found.root, store.join("leaf"));
    }

    #[test]
    fn damaged_links_are_no_links() {
        let root = fol_testkit::TempFixture::new("fol_links_damaged");
        std::fs::create_dir_all(root.path()).unwrap();
        for text in [
            "",
            "version: 9\n",
            "version: 1\nnonsense\n",
            "version: 1\n  link: a b\n",
        ] {
            std::fs::write(root.join(".links"), text).unwrap();
            assert_eq!(StoreLinks::read(root.path()), None, "{text:?}");
        }
    }
}
