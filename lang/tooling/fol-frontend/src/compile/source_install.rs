use super::FrontendArtifactExecutionSelection;
use crate::{FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult, FrontendWorkspace};
use std::{
    collections::BTreeSet,
    fs, io,
    path::{Path, PathBuf},
};

const STATE: &str = ".fol-source-installs";

pub(super) struct SourceInstall {
    pub name: String,
    pub destination: PathBuf,
    source_package: PathBuf,
    source_relative: PathBuf,
    dest_relative: PathBuf,
    prefix: PathBuf,
}

fn invalid(message: impl Into<String>) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

fn fs_error(path: &Path, error: io::Error) -> FrontendError {
    FrontendError::new(
        FrontendErrorKind::CommandFailed,
        format!("directory install at '{}': {error}", path.display()),
    )
}

fn metadata(path: &Path) -> FrontendResult<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(data) => Ok(Some(data)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(fs_error(path, error)),
    }
}

fn directory(path: &Path, create: bool) -> FrontendResult<()> {
    match metadata(path)? {
        Some(data) if data.file_type().is_dir() => Ok(()),
        None if create => fs::create_dir(path).map_err(|error| fs_error(path, error)),
        _ => Err(invalid(format!(
            "not a regular directory: '{}'",
            path.display()
        ))),
    }
}

fn descend(root: &Path, relative: &Path, create: bool) -> FrontendResult<PathBuf> {
    let mut at = root.to_path_buf();
    for component in relative.components() {
        let std::path::Component::Normal(part) = component else {
            return Err(invalid(format!(
                "unsafe directory path '{}'",
                relative.display()
            )));
        };
        at.push(part);
        directory(&at, create)?;
    }
    Ok(at)
}

fn overlap(left: &Path, right: &Path) -> bool {
    left.starts_with(right) || right.starts_with(left)
}

fn resolve_dependency_directory(
    workspace: &FrontendWorkspace,
    config: &FrontendConfig,
    package_root: &Path,
    raw: &str,
) -> FrontendResult<Option<(PathBuf, PathBuf)>> {
    let rest = raw
        .strip_prefix("$dep/")
        .ok_or_else(|| invalid(format!("expected $dep/ path, got '{raw}'")))?;
    let Some((alias, export_name)) = rest.split_once('/') else {
        return Err(invalid(format!(
            "invalid dependency directory path '{raw}'"
        )));
    };
    let resolved = super::resolve_dependency_exported_path(
        workspace,
        config,
        package_root,
        alias,
        export_name,
        fol_build::BuildRuntimeDependencyExportKind::Dir,
    )?;
    match resolved {
        super::ResolvedDependencyExport::Path {
            dep_root,
            relative_path: exported_path,
        } => {
            let dep_package = dep_root
                .canonicalize()
                .map_err(|error| fs_error(&dep_root, error))?;
            let normalized = fol_build::action_graph::canonical_relative_path(&exported_path)
                .map_err(|reason| invalid(format!("dependency directory '{raw}': {reason}")))?;
            Ok(Some((dep_package, PathBuf::from(normalized))))
        }
        super::ResolvedDependencyExport::DeferredGenerated => Ok(None),
        super::ResolvedDependencyExport::InlineBytes(_) => Err(invalid(format!(
            "dependency directory '{raw}' resolved to inline file bytes"
        ))),
    }
}

pub(super) fn plan(
    workspace: &FrontendWorkspace,
    selections: &[FrontendArtifactExecutionSelection],
    config: &FrontendConfig,
) -> FrontendResult<Vec<SourceInstall>> {
    let mut packages = BTreeSet::new();
    let mut reserved = BTreeSet::new();
    let mut tasks: Vec<SourceInstall> = Vec::new();
    for selection in selections {
        let Some(binding) = &selection.graph_binding else {
            continue;
        };
        if !packages.insert(&selection.package_root) {
            continue;
        }
        let package = selection
            .package_root
            .canonicalize()
            .map_err(|error| fs_error(&selection.package_root, error))?;
        let prefix = config
            .install_prefix_override
            .clone()
            .unwrap_or_else(|| selection.package_root.join(".fol/install"));
        let prefix = std::path::absolute(&prefix).map_err(|error| fs_error(&prefix, error))?;
        if binding
            .graph
            .artifacts()
            .iter()
            .any(|artifact| !artifact.abi_exports.is_empty())
        {
            reserved.insert(prefix.join("include"));
            reserved.insert(prefix.join("share/fol/abi"));
        }
        for install in binding.graph.installs() {
            let Some(target) = &install.target else {
                continue;
            };
            let projected = Path::new(&install.projected_destination);
            let destination =
                std::path::absolute(projected).map_err(|error| fs_error(projected, error))?;
            match target {
                fol_package::BuildInstallTarget::DirectoryPath(raw) => {
                    let normalized = fol_build::action_graph::canonical_relative_path(raw)
                        .map_err(|reason| {
                            invalid(format!("install step '{}': {reason}", install.name))
                        })?;
                    let dest_relative = PathBuf::from(&normalized);
                    if *raw != normalized
                        || dest_relative.starts_with(STATE)
                        || destination != prefix.join(&dest_relative)
                    {
                        return Err(invalid(format!(
                            "install step '{}' has a non-canonical or reserved directory path",
                            install.name
                        )));
                    }
                    let (source_package, source_relative) = if raw.starts_with("$dep/") {
                        let Some(resolved) =
                            resolve_dependency_directory(workspace, config, &package, raw)?
                        else {
                            reserved.insert(destination);
                            continue;
                        };
                        resolved
                    } else {
                        (package.clone(), dest_relative.clone())
                    };
                    let source = descend(&source_package, &source_relative, false)?;
                    if overlap(&source, &destination) || prefix.starts_with(&source) {
                        return Err(invalid(format!(
                            "install step '{}' overlaps its source directory",
                            install.name
                        )));
                    }
                    if tasks
                        .iter()
                        .any(|task| overlap(&task.destination, &destination))
                    {
                        return Err(invalid(format!(
                            "install step '{}' overlaps another installed directory",
                            install.name
                        )));
                    }
                    tasks.push(SourceInstall {
                        name: install.name.clone(),
                        destination,
                        source_package,
                        source_relative,
                        dest_relative,
                        prefix: prefix.clone(),
                    });
                }
                _ => {
                    reserved.insert(destination);
                }
            }
        }
    }
    for task in &tasks {
        if reserved.iter().any(|path| overlap(path, &task.destination)) {
            return Err(invalid(format!(
                "install step '{}' overlaps another declared output",
                task.name
            )));
        }
    }
    Ok(tasks)
}

fn copy_tree(source: &Path, stage: &Path) -> FrontendResult<()> {
    directory(stage, true)?;
    let mut pending = vec![(source.to_path_buf(), stage.to_path_buf())];
    while let Some((from, to)) = pending.pop() {
        let items = fs::read_dir(&from).map_err(|error| fs_error(&from, error))?;
        for item in items {
            let item = item.map_err(|error| fs_error(&from, error))?;
            let path = item.path();
            let kind = item.file_type().map_err(|error| fs_error(&path, error))?;
            let destination = to.join(item.file_name());
            if kind.is_dir() {
                directory(&destination, true)?;
                pending.push((path, destination));
            } else if kind.is_file() {
                fs::copy(&path, &destination).map_err(|error| fs_error(&destination, error))?;
            } else {
                return Err(invalid(format!(
                    "not an installable file or directory: '{}'",
                    path.display()
                )));
            }
        }
    }
    Ok(())
}

fn remove_tree(path: &Path) -> FrontendResult<()> {
    if metadata(path)?.is_some() {
        directory(path, false)?;
        fs::remove_dir_all(path).map_err(|error| fs_error(path, error))?;
    }
    Ok(())
}

impl SourceInstall {
    pub fn publish(&self) -> FrontendResult<()> {
        fs::create_dir_all(&self.prefix).map_err(|error| fs_error(&self.prefix, error))?;
        directory(&self.prefix, false)?;
        let prefix = self
            .prefix
            .canonicalize()
            .map_err(|error| fs_error(&self.prefix, error))?;
        let source = descend(&self.source_package, &self.source_relative, false)?;
        let destination = prefix.join(&self.dest_relative);
        if overlap(&source, &destination) || prefix.starts_with(&source) {
            return Err(invalid("destination and source directory are not disjoint"));
        }

        let state = descend(&prefix, Path::new(STATE), true)?;
        let lockfile = state.join("publish.lock");
        if metadata(&lockfile)?.is_some_and(|data| !data.file_type().is_file()) {
            return Err(invalid("invalid directory install lock"));
        }
        let _lock = fol_build::materialize::wait_while_locked(|| {
            fol_build::materialize::MaterializeLock::acquire(&state, "publish")
        })
        .map_err(|error| FrontendError::new(FrontendErrorKind::CommandFailed, error.to_string()))?;
        descend(
            &prefix,
            self.dest_relative.parent().unwrap_or(Path::new("")),
            true,
        )?;
        let key = fol_abi::sha256_hex(self.dest_relative.as_os_str().as_encoded_bytes());
        let journal = descend(&state, Path::new(&key), true)?;
        let claim = journal.join("owner");
        let owner = source.as_os_str().as_encoded_bytes();
        let stage = journal.join("incoming");
        let previous = journal.join("previous");

        match metadata(&claim)? {
            Some(data)
                if data.file_type().is_file()
                    && fs::read(&claim).map_err(|error| fs_error(&claim, error))? == owner => {}
            Some(_) => {
                return Err(invalid(format!(
                    "directory already belongs to another install: '{}'",
                    destination.display()
                )))
            }
            None => {
                if metadata(&destination)?.is_some() {
                    return Err(invalid(format!(
                        "refusing to replace an unowned directory: '{}'",
                        destination.display()
                    )));
                }
                fs::write(&claim, owner).map_err(|error| fs_error(&claim, error))?;
            }
        }
        if metadata(&destination)?.is_some() {
            directory(&destination, false)?;
            remove_tree(&previous)?;
        } else if metadata(&previous)?.is_some() {
            directory(&previous, false)?;
            fs::rename(&previous, &destination).map_err(|error| fs_error(&destination, error))?;
        }
        remove_tree(&stage)?;
        if let Err(error) = copy_tree(&source, &stage) {
            remove_tree(&stage)?;
            return Err(error);
        }
        if metadata(&destination)?.is_some() {
            fs::rename(&destination, &previous).map_err(|error| fs_error(&destination, error))?;
        }
        if let Err(error) = fs::rename(&stage, &destination) {
            if metadata(&previous)?.is_some() {
                fs::rename(&previous, &destination)
                    .map_err(|rollback| fs_error(&destination, rollback))?;
            }
            return Err(fs_error(&destination, error));
        }
        remove_tree(&previous)?;
        Ok(())
    }
}
