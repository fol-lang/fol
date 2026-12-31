//! Puts the packages of a graph into the project's store.
//!
//! Every git package has one directory in `<store>/.packages`, a local package
//! stays where it is, and `<store>/.links` connects them. `<store>/<alias>`
//! leads to the packages that the workspace members ask for themselves.

use super::graph::{Package, PackageGraph, PackageSource};
use crate::{FrontendError, FrontendErrorKind, FrontendResult};
use fol_package::{LinkedPackage, StoreLinks, STORE_LINKS_FILE, STORE_PACKAGES_DIR};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

/// Replace `path` with `contents` so a reader sees the old file or the new
/// one, never a prefix: an interrupted plain write leaves a truncated
/// `fol.lock` that pins nothing.
pub(crate) fn write_file_atomically(path: &Path, contents: &str) -> std::io::Result<()> {
    let staging = beside(path);
    std::fs::write(&staging, contents)?;
    std::fs::rename(&staging, path).inspect_err(|_| {
        let _ = std::fs::remove_file(&staging);
    })
}

/// A name of this process's own next to `path`.
fn beside(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".tmp-{}", std::process::id()));
    PathBuf::from(name)
}

/// Resolve a path for comparison even when it does not exist yet.
fn comparable_path(path: &Path) -> PathBuf {
    if let Ok(resolved) = path.canonicalize() {
        return resolved;
    }
    match (path.parent(), path.file_name()) {
        (Some(parent), Some(name)) => comparable_path(parent).join(name),
        _ => path.to_path_buf(),
    }
}

/// The files of a package tree: the path in the copy, and where it is read
/// from. A directory has no file to read.
type PackageFiles = BTreeMap<PathBuf, Option<PathBuf>>;

/// Lists what belongs to the package at `root`. Of a working directory, the
/// output of builds and tools does not.
fn package_files(root: &Path, is_checkout: bool) -> FrontendResult<PackageFiles> {
    let root = std::fs::canonicalize(root)?;
    let mut files = PackageFiles::new();
    let mut open = Vec::new();
    collect_package_files(
        &root,
        &root,
        Path::new(""),
        is_checkout,
        &mut open,
        &mut files,
    )?;
    Ok(files)
}

fn is_left_out(name: &std::ffi::OsStr, is_checkout: bool) -> bool {
    let name = name.to_string_lossy();
    matches!(name.as_ref(), ".git" | ".fol")
        || (!is_checkout
            && (matches!(
                name.as_ref(),
                ".direnv" | "target" | "result" | "node_modules"
            ) || name.ends_with(".mod")))
}

fn collect_package_files(
    root: &Path,
    from: &Path,
    to: &Path,
    is_checkout: bool,
    open: &mut Vec<PathBuf>,
    files: &mut PackageFiles,
) -> FrontendResult<()> {
    let refuse =
        |message: String| Err(FrontendError::new(FrontendErrorKind::InvalidInput, message));
    let canonical = std::fs::canonicalize(from)?;
    if open.contains(&canonical) {
        return refuse(format!(
            "refusing to copy package tree '{}': directory cycle detected at '{}'",
            root.display(),
            from.display()
        ));
    }
    open.push(canonical);
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let from = entry.path();
        let to = to.join(entry.file_name());
        let resolved = if entry.file_type()?.is_symlink() {
            let Ok(resolved) = std::fs::canonicalize(&from) else {
                continue;
            };
            if !resolved.starts_with(root) {
                return refuse(format!(
                    "symlink '{}' escapes package root '{}'",
                    from.display(),
                    root.display()
                ));
            }
            resolved
        } else {
            from
        };
        if resolved.is_dir() {
            if !is_left_out(&entry.file_name(), is_checkout) {
                files.insert(to.clone(), None);
                collect_package_files(root, &resolved, &to, is_checkout, open, files)?;
            }
        } else if resolved.is_file() {
            files.insert(to, Some(resolved));
        }
    }
    open.pop();
    Ok(())
}

fn remove_entry(path: &Path) -> FrontendResult<()> {
    let Ok(found) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if found.is_dir() {
        std::fs::remove_dir_all(path)?;
    } else {
        std::fs::remove_file(path)?;
    }
    Ok(())
}

fn same_contents(left: &Path, right: &Path) -> bool {
    let length = |path: &Path| std::fs::symlink_metadata(path).map(|found| found.len());
    matches!((length(left), length(right)), (Ok(left), Ok(right)) if left == right)
        && matches!((std::fs::read(left), std::fs::read(right)), (Ok(left), Ok(right)) if left == right)
}

/// Makes the directory `to` the same as the package at `from`. What is right
/// already is not touched, so a build that reads it at the same time does not
/// notice.
fn copy_package(from: &Path, to: &Path, is_checkout: bool) -> FrontendResult<()> {
    let (source, target) = (comparable_path(from), comparable_path(to));
    if source == target {
        return Ok(());
    }
    if source.starts_with(&target) || target.starts_with(&source) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "refusing to materialize '{}' into '{}': one path contains the other",
                from.display(),
                to.display()
            ),
        ));
    }
    let files = package_files(from, is_checkout)?;
    if !std::fs::symlink_metadata(to).is_ok_and(|found| found.is_dir()) {
        remove_entry(to)?;
        let staging = beside(to);
        remove_entry(&staging)?;
        std::fs::create_dir_all(&staging)?;
        for (path, file) in &files {
            match file {
                None => std::fs::create_dir_all(staging.join(path))?,
                Some(file) => {
                    std::fs::copy(file, staging.join(path))?;
                }
            }
        }
        std::fs::rename(&staging, to).inspect_err(|_| {
            let _ = std::fs::remove_dir_all(&staging);
        })?;
        return Ok(());
    }
    remove_extra_entries(to, Path::new(""), &files)?;
    for (path, file) in &files {
        let target = to.join(path);
        match file {
            None => std::fs::create_dir_all(&target)?,
            Some(file) if same_contents(file, &target) => {}
            Some(file) => {
                let staging = beside(&target);
                std::fs::copy(file, &staging)?;
                std::fs::rename(&staging, &target)?;
            }
        }
    }
    Ok(())
}

/// Removes what the package does not have, or has as another kind of entry.
fn remove_extra_entries(root: &Path, inside: &Path, files: &PackageFiles) -> FrontendResult<()> {
    for entry in std::fs::read_dir(root.join(inside))? {
        let entry = entry?;
        let path = inside.join(entry.file_name());
        let kind = entry.file_type()?;
        match files.get(&path) {
            Some(None) if kind.is_dir() => remove_extra_entries(root, &path, files)?,
            Some(Some(_)) if kind.is_file() => {}
            _ => remove_entry(&root.join(&path))?,
        }
    }
    Ok(())
}

/// Points `slot` at the package at `root`. Where the system has no such links,
/// the slot is a copy.
fn point_slot(store_root: &Path, slot: &Path, root: &Path) -> FrontendResult<()> {
    let (source, target) = (comparable_path(root), comparable_path(slot));
    let is_slot_itself = std::fs::symlink_metadata(slot).is_ok_and(|found| !found.is_symlink());
    if source == target && is_slot_itself {
        return Ok(());
    }
    if source.starts_with(slot) || slot.starts_with(&source) {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "refusing to link '{}' into '{}': one path contains the other",
                root.display(),
                slot.display()
            ),
        ));
    }
    #[cfg(unix)]
    {
        let link = root.strip_prefix(store_root).unwrap_or(root);
        if std::fs::read_link(slot).ok().as_deref() == Some(link) {
            return Ok(());
        }
        if std::fs::symlink_metadata(slot).is_ok_and(|found| found.is_dir()) {
            remove_entry(slot)?;
        }
        // The link gets a name of its own first, so that the slot changes in one
        // step for every other process.
        let staging = beside(slot);
        remove_entry(&staging)?;
        std::os::unix::fs::symlink(link, &staging)?;
        std::fs::rename(&staging, slot).inspect_err(|_| {
            let _ = std::fs::remove_file(&staging);
        })?;
        Ok(())
    }
    #[cfg(not(unix))]
    {
        let _ = store_root;
        copy_package(root, slot, false)
    }
}

/// How much of the store is brought up to date.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Projection {
    /// Copies are compared with their sources, and packages without a use are
    /// removed.
    Complete,
    /// A copy that is there is right, for its name has its commit.
    Missing,
}

fn shown_name(package: &Package, label: &str) -> String {
    let plain: String = format!("{}-{label}", package.name)
        .chars()
        .take(80)
        .map(|part| {
            if part.is_ascii_alphanumeric() || matches!(part, '.' | '-' | '_') {
                part
            } else {
                '_'
            }
        })
        .collect();
    plain
}

/// The root of every package in the store. Packages with one source and
/// different dependencies each need a root of their own.
fn package_roots(graph: &PackageGraph, store_root: &Path) -> Vec<PathBuf> {
    let origin = |package: &Package| match &package.source {
        PackageSource::Git {
            repository,
            revision,
            ..
        } => format!("{repository} {revision}"),
        _ => package.root.to_string_lossy().into_owned(),
    };
    let mut uses: BTreeMap<String, usize> = BTreeMap::new();
    for package in &graph.packages {
        *uses.entry(origin(package)).or_default() += 1;
    }
    let packages_root = store_root.join(STORE_PACKAGES_DIR);
    graph
        .packages
        .iter()
        .map(|package| {
            let origin = origin(package);
            let is_only = uses[&origin] == 1;
            match &package.source {
                PackageSource::Git { revision, tag, .. } => {
                    let label = tag
                        .clone()
                        .unwrap_or_else(|| revision.chars().take(12).collect());
                    let name = shown_name(package, &label);
                    let hash = if is_only {
                        fol_package::stable_hash([origin.as_str()])
                    } else {
                        fol_package::stable_hash([origin.as_str(), package.closure.as_str()])
                    };
                    packages_root.join(format!("{name}-{hash}"))
                }
                PackageSource::Directory if !is_only && !package.is_member => {
                    let name = shown_name(package, "local");
                    packages_root.join(format!("{name}-{}", package.closure))
                }
                _ => package.root.clone(),
            }
        })
        .collect()
}

/// The aliases on which all workspace members agree.
fn agreed_aliases(graph: &PackageGraph) -> BTreeMap<String, usize> {
    let mut agreed: BTreeMap<String, Option<usize>> = BTreeMap::new();
    for member in graph.packages.iter().filter(|package| package.is_member) {
        for (alias, index) in &member.links {
            agreed
                .entry(alias.clone())
                .and_modify(|known| {
                    if *known != Some(*index) {
                        *known = None;
                    }
                })
                .or_insert(Some(*index));
        }
    }
    agreed
        .into_iter()
        .filter(|(alias, _)| {
            alias != fol_package::GIT_STORE_DIR_NAME && alias != fol_package::SHARED_CACHE_DIR_NAME
        })
        .filter_map(|(alias, index)| Some((alias, index?)))
        .collect()
}

/// One writer at a time. The system releases it when the holder ends.
fn lock_store(store_root: &Path) -> Option<std::fs::File> {
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(store_root.join(".lock"))
        .ok()?;
    file.lock().ok()?;
    Some(file)
}

/// Brings the store in line with the graph. `overrides` names the local
/// overrides that the graph was made with.
pub(super) fn project_packages(
    graph: &PackageGraph,
    store_root: &Path,
    project_root: &Path,
    projection: Projection,
    overrides: Option<String>,
) -> FrontendResult<()> {
    let has_links = graph
        .packages
        .iter()
        .any(|package| !package.links.is_empty());
    if !has_links && !store_root.join(STORE_LINKS_FILE).is_file() {
        return Ok(());
    }
    std::fs::create_dir_all(store_root)?;
    let store_root = &std::fs::canonicalize(store_root)?;
    let project_root = &comparable_path(project_root);
    let _writer = lock_store(store_root);

    let roots = package_roots(graph, store_root);
    let packages_root = store_root.join(STORE_PACKAGES_DIR);
    let mut made: BTreeMap<&PathBuf, &Package> = BTreeMap::new();
    for (package, root) in graph.packages.iter().zip(&roots) {
        if !root.starts_with(&packages_root) {
            continue;
        }
        if let Some(other) = made.insert(root, package) {
            return Err(FrontendError::new(
                FrontendErrorKind::Internal,
                format!(
                    "the packages '{}' and '{}' got the same directory '{}'",
                    other.label(),
                    package.label(),
                    root.display()
                ),
            ));
        }
        let is_checkout = matches!(package.source, PackageSource::Git { .. });
        let is_there = root.join("build.fol").is_file();
        if projection == Projection::Complete || !is_checkout || !is_there {
            std::fs::create_dir_all(&packages_root)?;
            copy_package(&package.root, root, is_checkout)?;
        }
    }

    let before = StoreLinks::read(store_root).unwrap_or_default();
    let aliases = agreed_aliases(graph);
    for alias in before
        .aliases
        .iter()
        .filter(|alias| !aliases.contains_key(*alias))
    {
        let slot = store_root.join(alias);
        let is_ours = cfg!(not(unix))
            || std::fs::symlink_metadata(&slot).is_ok_and(|found| found.is_symlink());
        if is_ours && !fol_package::is_unsafe_path_segment(alias) {
            remove_entry(&slot)?;
        }
    }
    for (alias, index) in &aliases {
        let slot = store_root.join(alias);
        let is_foreign = !before.aliases.contains(alias)
            && !store_root.starts_with(project_root)
            && std::fs::symlink_metadata(&slot).is_ok_and(|found| found.is_dir())
            && comparable_path(&slot) != roots[*index];
        if is_foreign {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "the store '{}' has its own package '{alias}', which no fetch put there; \
                     choose another store or another alias",
                    store_root.display()
                ),
            ));
        }
        point_slot(store_root, &slot, &roots[*index])?;
    }

    let packages = graph
        .packages
        .iter()
        .zip(&roots)
        .filter(|(package, _)| package.source != PackageSource::Standard)
        .map(|(package, root)| LinkedPackage {
            root: root.clone(),
            name: package.name.clone(),
            is_member: package.is_member,
            git: match &package.source {
                PackageSource::Git {
                    repository,
                    revision,
                    ..
                } => Some((repository.clone(), revision.clone())),
                _ => None,
            },
            links: package
                .links
                .iter()
                .map(|(alias, index)| (alias.clone(), roots[*index].clone()))
                .collect(),
        })
        .collect();
    let links = StoreLinks {
        overrides,
        aliases: aliases.into_keys().collect(),
        packages,
    };
    let text = links.render(store_root, project_root)?;
    let links_path = store_root.join(STORE_LINKS_FILE);
    if std::fs::read_to_string(&links_path).ok().as_deref() != Some(text.as_str()) {
        write_file_atomically(&links_path, &text)?;
    }
    if projection == Projection::Complete && packages_root.is_dir() {
        let used: BTreeSet<&PathBuf> = made.into_keys().collect();
        for entry in std::fs::read_dir(&packages_root)? {
            let path = entry?.path();
            if !used.contains(&path) {
                remove_entry(&path)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{copy_package, package_files, write_file_atomically};
    use std::path::Path;

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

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
        assert_eq!(std::fs::read_dir(root.path()).unwrap().count(), 1);
    }

    #[test]
    fn a_copy_follows_its_source_and_keeps_what_is_right() {
        let root = fol_testkit::TempFixture::new("fol_store_copy");
        let (from, to) = (root.join("from"), root.join("to"));
        write(&from.join("src/lib.fol"), "one");
        write(&from.join("src/old/x.fol"), "old");
        write(&from.join("target/tracked.fol"), "tracked");
        write(&from.join(".git/HEAD"), "ref");
        copy_package(&from, &to, true).unwrap();
        assert!(to.join("target/tracked.fol").is_file());
        assert!(!to.join(".git").exists());

        let kept = std::fs::metadata(to.join("target/tracked.fol")).unwrap();
        write(&from.join("src/lib.fol"), "two");
        std::fs::remove_dir_all(from.join("src/old")).unwrap();
        write(&from.join("src/old"), "a file now");
        write(&to.join("src/extra.fol"), "extra");
        copy_package(&from, &to, true).unwrap();
        let read = |path: &str| std::fs::read_to_string(to.join(path)).unwrap();
        assert_eq!(read("src/lib.fol"), "two");
        assert_eq!(read("src/old"), "a file now");
        assert!(!to.join("src/extra.fol").exists());
        let after = std::fs::metadata(to.join("target/tracked.fol")).unwrap();
        assert_eq!(kept.modified().unwrap(), after.modified().unwrap());

        assert!(copy_package(&from, &from.join("inside"), true).is_err());
        let working = package_files(&from, false).unwrap();
        assert!(!working.contains_key(Path::new("target")));
    }

    #[test]
    #[cfg(unix)]
    fn a_symlink_may_not_leave_the_package_or_run_in_a_circle() {
        let root = fol_testkit::TempFixture::new("fol_store_symlink");
        let outside = root.join("outside.txt");
        let from = root.join("from");
        write(&outside, "secret");
        write(&from.join("lib.fol"), "");
        std::os::unix::fs::symlink("lib.fol", from.join("same.fol")).unwrap();
        assert_eq!(package_files(&from, true).unwrap().len(), 2);
        std::os::unix::fs::symlink(&outside, from.join("escape.txt")).unwrap();
        let error = package_files(&from, true).unwrap_err();
        assert!(error.message().contains("escapes"));

        std::fs::remove_file(from.join("escape.txt")).unwrap();
        std::os::unix::fs::symlink(&from, from.join("loop")).unwrap();
        let error = package_files(&from, true).unwrap_err();
        assert!(error.message().contains("cycle"));
    }
}
