//! `fol tool abi package`: turn an installed prefix into a release archive.
//!
//! An installed prefix is what a consumer on this machine needs. A release
//! archive is what a consumer on a different machine needs, and the difference
//! is not just compression: it has to carry what the prefix leaves implicit --
//! which target it is for, what produced it, and a checksum a stranger can
//! verify -- and it must not carry what the prefix happens to have lying
//! around.
//!
//! A build tree also holds assembly and object files. They are not part of the
//! C surface, so a prefix that contains one is refused.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use crate::{
    cli::args::AbiPackageCommand, FrontendCommandResult, FrontendConfig, FrontendError,
    FrontendErrorKind, FrontendResult,
};

/// What a release archive is allowed to contain, as top-level directories.
const PUBLISHED_ROOTS: &[&str] = &["include", "lib", "share"];

/// File extensions of the build's intermediate files.
const REFUSED_EXTENSIONS: &[&str] = &["s", "o"];

pub fn abi_package_command(
    command: &AbiPackageCommand,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let prefix = resolve(&config.working_directory, &command.prefix);
    let prefix = prefix.canonicalize().map_err(|error| {
        invalid(format!(
            "could not read the prefix {}: {error}",
            prefix.display()
        ))
    })?;

    let mut files = Vec::new();
    for root in PUBLISHED_ROOTS {
        let directory = prefix.join(root);
        if directory.is_dir() {
            collect(&directory, &prefix, &mut files)?;
        }
    }
    files.sort();
    if files.is_empty() {
        return Err(invalid(format!(
            "{} contains none of {}; it is not an installed prefix",
            prefix.display(),
            PUBLISHED_ROOTS.join(", ")
        )));
    }
    refuse_intermediates(&files)?;

    // The manifest is what makes the archive self-describing: the target and
    // the two fingerprints come from it rather than from the packaging
    // command's own idea of what was built.
    let manifest_path = sole_manifest(&prefix)?;
    let manifest = read_manifest(&manifest_path)?;
    // On Windows the library itself lies among the programs.
    let surface = &manifest.surface;
    if surface.interface.target.os() == fol_types::TargetOs::Windows {
        let name = surface
            .interface
            .target
            .shared_library_file_name(&surface.artifact);
        let library = Path::new("bin").join(name);
        if !prefix.join(&library).is_file() {
            return Err(invalid(format!("{} is missing", library.display())));
        }
        files.push(library);
        files.sort();
    }

    let license = command
        .license
        .as_ref()
        .map(|path| resolve(&config.working_directory, path));
    let staged = stage(&prefix, &files, &manifest, license.as_deref())?;
    let out = resolve(&config.working_directory, &command.out);
    pack(&staged.root, &out)?;

    let mut result = FrontendCommandResult::new(
        "tool abi package",
        format!(
            "packaged {} for {} into {}",
            manifest.surface.artifact,
            manifest.surface.interface.target.rust_target_triple(),
            out.display()
        ),
    );
    result.artifacts.push(crate::FrontendArtifactSummary::new(
        crate::FrontendArtifactKind::ReleaseArchive,
        manifest.surface.artifact.clone(),
        Some(out),
    ));
    result.payload = Some(staged.report.join("\n"));
    Ok(result)
}

struct Staged {
    root: PathBuf,
    report: Vec<String>,
    /// Kept so the staging directory outlives the tar invocation.
    _fixture: TempDirectory,
}

/// Build the archive tree: the published roots verbatim, plus the three files
/// that make it verifiable.
fn stage(
    prefix: &Path,
    files: &[PathBuf],
    manifest: &fol_abi::AbiManifest,
    license: Option<&Path>,
) -> FrontendResult<Staged> {
    let artifact = &manifest.surface.artifact;
    if artifact.is_empty()
        || artifact == "."
        || artifact == ".."
        || artifact.starts_with('-')
        || artifact.contains('/')
        || artifact.contains('\\')
    {
        return Err(invalid(format!(
            "invalid ABI archive artifact name '{artifact}'"
        )));
    }
    let canonical_prefix = std::fs::canonicalize(prefix)
        .map_err(|error| invalid(format!("could not resolve {}: {error}", prefix.display())))?;
    let fixture = TempDirectory::new("fol-abi-package")?;
    let root = fixture.path().join(artifact);
    std::fs::create_dir_all(&root)
        .map_err(|error| failed(format!("could not stage the archive: {error}")))?;

    for relative in files {
        if relative.is_absolute()
            || relative
                .components()
                .any(|component| !matches!(component, std::path::Component::Normal(_)))
        {
            return Err(invalid(format!(
                "unsafe archive member path '{}'",
                relative.display()
            )));
        }
        let source = prefix.join(relative);
        let canonical_source = std::fs::canonicalize(&source)
            .map_err(|error| failed(format!("could not stage {}: {error}", relative.display())))?;
        if !canonical_source.starts_with(&canonical_prefix) || !canonical_source.is_file() {
            return Err(invalid(format!(
                "{} escapes the prefix '{}'",
                relative.display(),
                prefix.display()
            )));
        }
        let destination = root.join(relative);
        if let Some(parent) = destination.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                failed(format!("could not stage {}: {error}", relative.display()))
            })?;
        }
        // A name that leads to another file of its directory stays one.
        #[cfg(unix)]
        if let Some(target) = sibling_link(&source) {
            std::os::unix::fs::symlink(target, &destination).map_err(|error| {
                failed(format!("could not stage {}: {error}", relative.display()))
            })?;
            continue;
        }
        std::fs::copy(&canonical_source, &destination)
            .map_err(|error| failed(format!("could not stage {}: {error}", relative.display())))?;
    }

    if let Some(license) = license {
        std::fs::copy(license, root.join("LICENSE")).map_err(|error| {
            invalid(format!(
                "could not read the license {}: {error}",
                license.display()
            ))
        })?;
    }

    // Checksums over the staged bytes, so what is verified is what shipped.
    let mut checksums = String::new();
    let mut report = Vec::new();
    for relative in files {
        let bytes = std::fs::read(root.join(relative)).map_err(|error| {
            failed(format!("could not re-read {}: {error}", relative.display()))
        })?;
        checksums.push_str(&fol_abi::sha256_hex(&bytes));
        checksums.push_str("  ");
        checksums.push_str(&relative.display().to_string());
        checksums.push('\n');
    }
    write(&root.join("CHECKSUMS.sha256"), &checksums)?;

    let provenance = provenance_document(manifest, files.len());
    write(&root.join("PROVENANCE"), &provenance)?;
    write(&root.join("SBOM"), &sbom_document(manifest))?;

    report.push(format!("archive root: {}", manifest.surface.artifact));
    report.push(format!(
        "target: {}",
        manifest.surface.interface.target.rust_target_triple()
    ));
    report.push(format!(
        "abi: {}.{}",
        manifest.surface.major, manifest.surface.minor
    ));
    report.push(format!("files: {}", files.len()));
    for relative in files {
        report.push(format!("  {}", relative.display()));
    }
    report.push("  CHECKSUMS.sha256".to_string());
    report.push("  PROVENANCE".to_string());
    report.push("  SBOM".to_string());
    if license.is_some() {
        report.push("  LICENSE".to_string());
    }

    Ok(Staged {
        root,
        report,
        _fixture: fixture,
    })
}

/// What a link names, when that is a file beside it.
#[cfg(unix)]
fn sibling_link(path: &Path) -> Option<PathBuf> {
    let target = std::fs::read_link(path).ok()?;
    let mut parts = target.components();
    let is_name = matches!(parts.next(), Some(std::path::Component::Normal(_)));
    (is_name && parts.next().is_none()).then_some(target)
}

fn provenance_document(manifest: &fol_abi::AbiManifest, files: usize) -> String {
    let surface = &manifest.surface;
    format!(
        "artifact: {}\ntarget: {}\nabi: {}.{}\nsymbols: {}\npublished-files: {files}\n\
         interface-fingerprint: {}\nbuild-fingerprint: {}\nfol: {}\n",
        surface.artifact,
        surface.interface.target.rust_target_triple(),
        surface.major,
        surface.minor,
        surface.interface.routines.len(),
        manifest.interface_fingerprint(),
        manifest.build_fingerprint(),
        env!("CARGO_PKG_VERSION"),
    )
}

/// The components that produced this surface, by pinned revision.
///
/// Deliberately not a generic dependency dump: what a consumer of a C library
/// can act on is which toolchain measured the layouts, because that is what
/// they would have to match to reproduce the archive.
fn sbom_document(manifest: &fol_abi::AbiManifest) -> String {
    let mut out = format!(
        "component: {}\nversion: {}.{}\ntype: c-library\ntarget: {}\n",
        manifest.surface.artifact,
        manifest.surface.major,
        manifest.surface.minor,
        manifest.surface.interface.target.rust_target_triple(),
    );
    out.push_str(&format!("producer: fol {}\n", env!("CARGO_PKG_VERSION")));
    for (name, revision) in [
        ("parc", fol_interop::LOCKED_PARC_REVISION),
        ("linc", fol_interop::LOCKED_LINC_REVISION),
        ("gerc", fol_interop::LOCKED_GERC_REVISION),
    ] {
        out.push_str(&format!("producer-component: {name}@{revision}\n"));
    }
    out
}

#[cfg(unix)]
type DirVisitKey = (u64, u64);
#[cfg(not(unix))]
type DirVisitKey = PathBuf;

fn dir_visit_key(path: &Path) -> FrontendResult<DirVisitKey> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path)
            .map_err(|error| invalid(format!("could not inspect {}: {error}", path.display())))?;
        Ok((meta.dev(), meta.ino()))
    }
    #[cfg(not(unix))]
    {
        std::fs::canonicalize(path)
            .map_err(|error| invalid(format!("could not resolve {}: {error}", path.display())))
    }
}

/// Every regular file under `directory`, as paths relative to `prefix`.
fn collect(directory: &Path, prefix: &Path, into: &mut Vec<PathBuf>) -> FrontendResult<()> {
    let canonical_prefix = std::fs::canonicalize(prefix)
        .map_err(|error| invalid(format!("could not resolve {}: {error}", prefix.display())))?;
    let canonical_dir = std::fs::canonicalize(directory).map_err(|error| {
        invalid(format!(
            "could not resolve {}: {error}",
            directory.display()
        ))
    })?;
    if !canonical_dir.starts_with(&canonical_prefix) {
        return Err(invalid(format!(
            "{} escapes the prefix '{}'",
            directory.display(),
            prefix.display()
        )));
    }
    let mut visited = std::collections::BTreeSet::new();
    collect_inner(&canonical_dir, &canonical_prefix, into, &mut visited)
}

fn collect_inner(
    directory: &Path,
    canonical_prefix: &Path,
    into: &mut Vec<PathBuf>,
    visited: &mut std::collections::BTreeSet<DirVisitKey>,
) -> FrontendResult<()> {
    let visit_key = dir_visit_key(directory)?;
    if !visited.insert(visit_key) {
        return Err(invalid(format!(
            "directory cycle detected at {} under prefix {}",
            directory.display(),
            canonical_prefix.display()
        )));
    }
    let entries = std::fs::read_dir(directory)
        .map_err(|error| invalid(format!("could not read {}: {error}", directory.display())))?;
    for entry in entries {
        let entry =
            entry.map_err(|error| invalid(format!("could not read a directory entry: {error}")))?;
        let path = entry.path();
        let file_type = entry
            .file_type()
            .map_err(|error| invalid(format!("could not inspect {}: {error}", path.display())))?;
        if file_type.is_symlink() {
            let resolved = std::fs::canonicalize(&path).map_err(|error| {
                invalid(format!(
                    "broken symlink {} under prefix: {error}",
                    path.display()
                ))
            })?;
            if !resolved.starts_with(canonical_prefix) {
                return Err(invalid(format!(
                    "{} escapes the prefix through a symlink",
                    path.display()
                )));
            }
            if resolved.is_dir() {
                collect_inner(&resolved, canonical_prefix, into, visited)?;
            } else if resolved.is_file() {
                let relative = path
                    .strip_prefix(canonical_prefix)
                    .map_err(|_| failed(format!("{} escaped the prefix", path.display())))?;
                into.push(relative.to_path_buf());
            }
        } else if file_type.is_dir() {
            collect_inner(&path, canonical_prefix, into, visited)?;
        } else if file_type.is_file() {
            let relative = path
                .strip_prefix(canonical_prefix)
                .map_err(|_| failed(format!("{} escaped the prefix", path.display())))?;
            into.push(relative.to_path_buf());
        }
    }
    Ok(())
}

/// Refuse a prefix carrying intermediate files of a build.
fn refuse_intermediates(files: &[PathBuf]) -> FrontendResult<()> {
    let offenders: Vec<String> = files
        .iter()
        .filter(|relative| {
            let extension = relative
                .extension()
                .map(|ext| ext.to_string_lossy().into_owned())
                .unwrap_or_default();
            REFUSED_EXTENSIONS.contains(&extension.as_str())
        })
        .map(|relative| relative.display().to_string())
        .collect();
    if offenders.is_empty() {
        return Ok(());
    }
    Err(invalid(format!(
        "the prefix contains build intermediates, which a release archive must not publish: {}",
        offenders.join(", ")
    ))
    .with_note("a C release archive carries headers, libraries, and manifests".to_string()))
}

/// The one export manifest in the prefix.
fn sole_manifest(prefix: &Path) -> FrontendResult<PathBuf> {
    let directory = prefix.join("share/fol/abi");
    let entries = std::fs::read_dir(&directory).map_err(|error| {
        invalid(format!(
            "could not read {}: {error}; an installed prefix records its ABI there",
            directory.display()
        ))
    })?;
    let mut manifests: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.to_string_lossy().ends_with(".folabi.json"))
        .collect();
    manifests.sort();
    match manifests.len() {
        1 => Ok(manifests.remove(0)),
        0 => Err(invalid(format!(
            "{} has no .folabi.json; there is nothing to describe the archive",
            directory.display()
        ))),
        count => Err(invalid(format!(
            "{} holds {count} manifests; package one artifact at a time",
            directory.display()
        ))),
    }
}

fn read_manifest(path: &Path) -> FrontendResult<fol_abi::AbiManifest> {
    let text = std::fs::read_to_string(path)
        .map_err(|error| invalid(format!("could not read {}: {error}", path.display())))?;
    fol_abi::AbiManifest::parse(&text)
        .map_err(|error| invalid(format!("{}: {error}", path.display())))
}

/// Stream the staged tree through tar and gzip, then publish the archive.
fn pack(root: &Path, out: &Path) -> FrontendResult<()> {
    let destination = out
        .parent()
        .ok_or_else(|| failed("the archive output has no parent".to_string()))?;
    std::fs::create_dir_all(destination).map_err(|error| {
        failed(format!(
            "could not create {}: {error}",
            destination.display()
        ))
    })?;
    let parent = root
        .parent()
        .ok_or_else(|| failed("the staged archive has no parent".to_string()))?;
    let name = root
        .file_name()
        .ok_or_else(|| failed("the staged archive has no name".to_string()))?;

    let scratch = TempDirectory::new_in(destination, ".fol-abi-archive")?;
    let staged = scratch.path().join("archive.tar.gz");
    let tar_log = scratch.path().join("tar.stderr");
    let create = |path: &Path| {
        File::create(path)
            .map_err(|error| failed(format!("could not create {}: {error}", path.display())))
    };
    let archive = create(&staged)?;
    let mut tar = Command::new("tar")
        .args(["-cf", "-"])
        .arg("-C")
        .arg(parent)
        .arg("--")
        .arg(name)
        .stdout(Stdio::piped())
        .stderr(create(&tar_log)?)
        .spawn()
        .map_err(|error| failed(format!("could not run tar: {error}")))?;
    let stream = tar.stdout.take().expect("piped tar stdout");
    let output = Command::new("gzip")
        .args(["-n", "-c"])
        .stdin(stream)
        .stdout(archive)
        .output();
    if !output.as_ref().is_ok_and(|output| output.status.success()) {
        let _ = tar.kill();
    }
    let status = tar
        .wait()
        .map_err(|error| failed(format!("could not wait for tar: {error}")))?;
    let output = output.map_err(|error| failed(format!("could not run gzip: {error}")))?;
    if !output.status.success() {
        return Err(failed(format!(
            "gzip failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if !status.success() {
        return Err(failed(format!(
            "tar failed ({status}): {}",
            std::fs::read_to_string(tar_log).unwrap_or_default().trim()
        )));
    }
    std::fs::rename(&staged, out)
        .map_err(|error| failed(format!("could not publish {}: {error}", out.display())))?;
    Ok(())
}

fn write(path: &Path, contents: &str) -> FrontendResult<()> {
    std::fs::write(path, contents)
        .map_err(|error| failed(format!("could not write {}: {error}", path.display())))
}

fn resolve(working_directory: &Path, path: &str) -> PathBuf {
    let candidate = Path::new(path);
    if candidate.is_absolute() {
        candidate.to_path_buf()
    } else {
        working_directory.join(candidate)
    }
}

fn invalid(message: String) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

fn failed(message: String) -> FrontendError {
    FrontendError::new(FrontendErrorKind::CommandFailed, message)
}

/// A staging directory removed when packaging finishes.
struct TempDirectory {
    path: PathBuf,
}

impl TempDirectory {
    fn new(label: &str) -> FrontendResult<Self> {
        Self::new_in(&std::env::temp_dir(), label)
    }

    fn new_in(parent: &Path, label: &str) -> FrontendResult<Self> {
        let path = parent.join(format!(
            "{label}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|elapsed| elapsed.as_nanos())
                .unwrap_or_default()
        ));
        std::fs::create_dir(&path)
            .map_err(|error| failed(format!("could not create a staging directory: {error}")))?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirectory {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use super::collect;

    #[test]
    #[cfg(unix)]
    fn collect_rejects_symlink_escape_and_cycle() {
        let fixture = fol_testkit::TempFixture::new("fol_abi_package_symlinks");
        let prefix = fixture.path().join("prefix");
        let outside = fixture.path().join("outside");
        std::fs::create_dir_all(&prefix).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        std::fs::write(outside.join("leak.h"), "int x;\n").unwrap();
        std::os::unix::fs::symlink(outside.join("leak.h"), prefix.join("leak.h")).unwrap();

        let mut files = Vec::new();
        let err = collect(&prefix, &prefix, &mut files)
            .expect_err("escaping symlink under prefix must fail");
        assert!(err.message().contains("escapes"));

        let cycle_prefix = fixture.path().join("cycle_prefix");
        std::fs::create_dir_all(&cycle_prefix).unwrap();
        std::os::unix::fs::symlink(&cycle_prefix, cycle_prefix.join("loop")).unwrap();
        let mut files = Vec::new();
        let err = collect(&cycle_prefix, &cycle_prefix, &mut files)
            .expect_err("symlink loop under prefix must fail");
        assert!(err.message().contains("cycle"));
    }
}
