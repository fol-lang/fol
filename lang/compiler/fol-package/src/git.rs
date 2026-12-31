use crate::{git_cache_path, git_store_path, PackageError, PackageErrorKind, PackageLocator};
use std::path::{Path, PathBuf};
use std::process::Command;

const CACHED_DEFAULT_HEAD: &str = "refs/fol/default-head";
const FETCH_DEFAULT_HEAD: &str = "+HEAD:refs/fol/default-head";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGitMaterialization {
    pub locator: PackageLocator,
    pub selected_revision: String,
    pub cache_root: PathBuf,
    pub store_root: PathBuf,
}

impl PackageGitMaterialization {
    pub fn new(
        cache_base_root: &Path,
        store_base_root: &Path,
        locator: PackageLocator,
        selected_revision: impl Into<String>,
    ) -> Self {
        let selected_revision = selected_revision.into();
        Self {
            cache_root: git_cache_path(cache_base_root, &locator),
            store_root: git_store_path(store_base_root, &locator, &selected_revision),
            locator,
            selected_revision,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PackageGitSourceSession {
    cache_base_root: PathBuf,
    store_base_root: PathBuf,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct PackageGitFetchOptions {
    pub offline: bool,
    pub refresh: bool,
}

impl PackageGitSourceSession {
    pub fn new(cache_base_root: impl Into<PathBuf>, store_base_root: impl Into<PathBuf>) -> Self {
        Self {
            cache_base_root: cache_base_root.into(),
            store_base_root: store_base_root.into(),
        }
    }

    pub fn cache_base_root(&self) -> &Path {
        &self.cache_base_root
    }

    pub fn store_base_root(&self) -> &Path {
        &self.store_base_root
    }

    pub fn plan_materialization(
        &self,
        locator: &PackageLocator,
        selected_revision: impl Into<String>,
    ) -> Result<PackageGitMaterialization, PackageError> {
        if locator.git.is_none() {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "git materialization requires a git locator, but '{}' is not remote git",
                    locator.raw
                ),
            ));
        }

        Ok(PackageGitMaterialization::new(
            &self.cache_base_root,
            &self.store_base_root,
            locator.clone(),
            selected_revision,
        ))
    }

    pub fn sync_source_cache_with_options(
        &self,
        locator: &PackageLocator,
        options: PackageGitFetchOptions,
    ) -> Result<PathBuf, PackageError> {
        let Some(git) = locator.git.as_ref() else {
            return Err(PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "git source cache sync requires a git locator, but '{}' is not remote git",
                    locator.raw
                ),
            ));
        };
        let uses_default = git.selector.rev.is_none()
            && git.selector.tag.is_none()
            && git.selector.branch.is_none();

        let cache_root = git_cache_path(&self.cache_base_root, locator);
        let _lock = RepositoryLock::acquire(&cache_root, locator)?;
        if cache_root.is_dir() {
            if !options.offline {
                // A tag that moved or vanished upstream does so here as well.
                let mut fetch = vec!["fetch", "--prune", "--no-tags"];
                if uses_default {
                    fetch.push("--atomic");
                }
                fetch.extend([
                    "origin",
                    "+refs/heads/*:refs/remotes/origin/*",
                    "+refs/tags/*:refs/tags/*",
                    FETCH_DEFAULT_HEAD,
                ]);
                run_git(
                    Some(&cache_root),
                    &fetch,
                    locator,
                    if options.refresh {
                        "refresh from source cache"
                    } else {
                        "fetch from source cache"
                    },
                )?;
            }
        } else {
            if options.offline {
                return Err(wrap_git_failure(
                    "read from offline git cache",
                    locator,
                    format!(
                        "cached source mirror '{}' does not exist",
                        cache_root.display()
                    ),
                ));
            }
            if let Some(parent) = cache_root.parent() {
                std::fs::create_dir_all(parent).map_err(|error| {
                    wrap_git_failure(
                        "create git cache parent directories",
                        locator,
                        error.to_string(),
                    )
                })?;
            }
            let repository = git.repository.as_str();
            validate_git_repository_arg(repository, locator)?;
            let staging = staging_path(&cache_root);
            remove_stale_staging(&staging, locator)?;
            run_git(
                None,
                &[
                    "clone",
                    "--",
                    repository,
                    staging.to_string_lossy().as_ref(),
                ],
                locator,
                "clone into source cache",
            )?;
            if uses_default {
                run_git(
                    Some(&staging),
                    &["update-ref", CACHED_DEFAULT_HEAD, "HEAD"],
                    locator,
                    "record cloned default revision",
                )?;
            }
            publish(&staging, &cache_root, locator, "publish source cache")?;
        }
        Ok(cache_root)
    }

    pub fn list_tags(
        &self,
        locator: &PackageLocator,
        cache_root: &Path,
    ) -> Result<Vec<String>, PackageError> {
        let raw = run_git_capture(
            Some(cache_root),
            &["tag", "-l"],
            locator,
            "list repository tags",
        )?;
        Ok(raw
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_string)
            .collect())
    }

    pub fn resolve_tag_revision(
        &self,
        locator: &PackageLocator,
        cache_root: &Path,
        tag: &str,
    ) -> Result<String, PackageError> {
        validate_git_ref_arg("tag", tag, locator)?;
        let spec = format!("refs/tags/{tag}^{{commit}}");
        run_git_capture(
            Some(cache_root),
            &["rev-parse", "--verify", "--end-of-options", spec.as_str()],
            locator,
            "resolve tag revision",
        )
        .map(|value| value.trim().to_string())
    }

    /// Where the local cache last saw a tag, without asking the repository.
    pub fn cached_tag_revision(&self, locator: &PackageLocator, tag: &str) -> Option<String> {
        let cache_root = git_cache_path(&self.cache_base_root, locator);
        let known = cache_root.is_dir();
        known.then(|| self.resolve_tag_revision(locator, &cache_root, tag).ok())?
    }

    /// Undoes edits in a checked-out revision. True when there were any.
    pub fn restore_checkout(
        &self,
        locator: &PackageLocator,
        revision: &str,
    ) -> Result<bool, PackageError> {
        let checkout = git_store_path(&self.store_base_root, locator, revision);
        if !checkout.join(".git").exists() {
            return Ok(false);
        }
        let is_right = || {
            let ask = |args: &[&str]| {
                run_git_capture(Some(&checkout), args, locator, "check a pinned revision")
            };
            let head = ask(&["rev-parse", "HEAD"])?;
            let edits = ask(&[
                "status",
                "--porcelain",
                "--ignored",
                "--untracked-files=normal",
                "--",
                ".",
                ":!.fol",
            ])?;
            Ok::<bool, PackageError>(head.trim() == revision && edits.is_empty())
        };
        if is_right().unwrap_or(true) {
            return Ok(false);
        }
        let _lock =
            RepositoryLock::acquire(&git_cache_path(&self.cache_base_root, locator), locator)?;
        for args in [
            ["checkout", "--force", revision, "--"],
            ["clean", "-ffdxq", "--", "."],
        ] {
            run_git(
                Some(&checkout),
                &args,
                locator,
                "restore an edited pinned revision",
            )?;
        }
        Ok(true)
    }

    /// Asks the repository for one commit that none of its branches and tags
    /// lead to any more.
    fn fetch_lost_revision(
        &self,
        locator: &PackageLocator,
        cache_root: &Path,
        revision: &str,
    ) -> Result<(), PackageError> {
        let commit = format!("{revision}^{{commit}}");
        let known = run_git_capture(
            Some(cache_root),
            &["rev-parse", "--verify", "--end-of-options", commit.as_str()],
            locator,
            "check pinned revision",
        );
        if known.is_ok() {
            return Ok(());
        }
        let _lock = RepositoryLock::acquire(cache_root, locator)?;
        run_git(
            Some(cache_root),
            &["fetch", "--no-tags", "--", "origin", revision],
            locator,
            "find the pinned revision, which no branch or tag leads to",
        )
    }

    pub fn resolve_revision(
        &self,
        locator: &PackageLocator,
        cache_root: &Path,
    ) -> Result<String, PackageError> {
        let git = locator.git.as_ref().ok_or_else(|| {
            PackageError::new(
                PackageErrorKind::InvalidInput,
                format!(
                    "git revision resolution requires a git locator, but '{}' is not remote git",
                    locator.raw
                ),
            )
        })?;
        let spec = if let Some(rev) = &git.selector.rev {
            validate_git_ref_arg("rev", rev, locator)?;
            format!("{rev}^{{commit}}")
        } else if let Some(tag) = &git.selector.tag {
            validate_git_ref_arg("tag", tag, locator)?;
            format!("refs/tags/{tag}^{{commit}}")
        } else if let Some(branch) = &git.selector.branch {
            validate_git_ref_arg("branch", branch, locator)?;
            format!("refs/remotes/origin/{branch}^{{commit}}")
        } else {
            let cached = format!("{CACHED_DEFAULT_HEAD}^{{commit}}");
            for candidate in [cached.as_str(), "refs/remotes/origin/HEAD^{commit}"] {
                if let Ok(revision) = run_git_capture(
                    Some(cache_root),
                    &["rev-parse", "--verify", "--end-of-options", candidate],
                    locator,
                    "resolve cached default revision",
                ) {
                    return Ok(revision.trim().to_string());
                }
            }
            "HEAD^{commit}".to_string()
        };
        run_git_capture(
            Some(cache_root),
            &["rev-parse", "--verify", "--end-of-options", spec.as_str()],
            locator,
            "resolve selected revision",
        )
        .map(|value| value.trim().to_string())
    }

    pub fn verify_selected_revision(
        &self,
        locator: &PackageLocator,
        selected_revision: &str,
    ) -> Result<(), PackageError> {
        let Some(expected_hash) = locator
            .git
            .as_ref()
            .and_then(|git| git.selector.hash.as_deref())
        else {
            return Ok(());
        };

        if selected_revision.starts_with(expected_hash) {
            return Ok(());
        }

        Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "git dependency '{}' resolved revision '{}' does not match required hash '{}'",
                locator.raw, selected_revision, expected_hash
            ),
        ))
    }

    pub fn materialize_revision_with_options(
        &self,
        locator: &PackageLocator,
        revision: &str,
        options: PackageGitFetchOptions,
    ) -> Result<PackageGitMaterialization, PackageError> {
        let trimmed_rev = revision.trim();
        let (cache_root, selected_revision) = if !trimmed_rev.is_empty() && !options.refresh {
            validate_git_ref_arg("revision", trimmed_rev, locator)?;
            self.verify_selected_revision(locator, trimmed_rev)?;
            let fast = PackageGitMaterialization::new(
                &self.cache_base_root,
                &self.store_base_root,
                locator.clone(),
                trimmed_rev.to_string(),
            );
            if fast.store_root.is_dir() {
                return Ok(fast);
            }
            let local_cache = git_cache_path(&self.cache_base_root, locator);
            let commit_spec = format!("{trimmed_rev}^{{commit}}");
            let cache_has_rev = local_cache.is_dir()
                && run_git_capture(
                    Some(&local_cache),
                    &[
                        "rev-parse",
                        "--verify",
                        "--end-of-options",
                        commit_spec.as_str(),
                    ],
                    locator,
                    "check cached revision",
                )
                .is_ok();
            let cache_root = if cache_has_rev {
                local_cache
            } else {
                let cache_root = self.sync_source_cache_with_options(locator, options)?;
                if !options.offline {
                    self.fetch_lost_revision(locator, &cache_root, trimmed_rev)?;
                }
                cache_root
            };
            (cache_root, trimmed_rev.to_string())
        } else {
            let cache_root = self.sync_source_cache_with_options(locator, options)?;
            let selected_revision = if trimmed_rev.is_empty() {
                self.resolve_revision(locator, &cache_root)?
            } else {
                validate_git_ref_arg("revision", trimmed_rev, locator)?;
                trimmed_rev.to_string()
            };
            (cache_root, selected_revision)
        };
        self.verify_selected_revision(locator, &selected_revision)?;
        let materialization = PackageGitMaterialization::new(
            &self.cache_base_root,
            &self.store_base_root,
            locator.clone(),
            selected_revision.clone(),
        );

        if materialization.store_root.is_dir() {
            return Ok(materialization);
        }
        let _lock = RepositoryLock::acquire(&cache_root, locator)?;
        if materialization.store_root.is_dir() {
            return Ok(materialization);
        }

        if let Some(parent) = materialization.store_root.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                wrap_git_failure(
                    "create materialized package parent directories",
                    locator,
                    error.to_string(),
                )
            })?;
        }

        let staging = staging_path(&materialization.store_root);
        remove_stale_staging(&staging, locator)?;
        run_git(
            None,
            &[
                "clone",
                "--no-checkout",
                "--",
                cache_root.to_string_lossy().as_ref(),
                staging.to_string_lossy().as_ref(),
            ],
            locator,
            "clone pinned materialization",
        )?;
        run_git(
            Some(&staging),
            &["checkout", "--force", selected_revision.as_str(), "--"],
            locator,
            "check out pinned revision",
        )?;
        publish(
            &staging,
            &materialization.store_root,
            locator,
            "publish pinned revision",
        )?;

        Ok(materialization)
    }

    pub fn materialize_selected_revision(
        &self,
        locator: &PackageLocator,
    ) -> Result<PackageGitMaterialization, PackageError> {
        self.materialize_selected_revision_with_options(locator, PackageGitFetchOptions::default())
    }

    pub fn materialize_selected_revision_with_options(
        &self,
        locator: &PackageLocator,
        options: PackageGitFetchOptions,
    ) -> Result<PackageGitMaterialization, PackageError> {
        let cache_root = self.sync_source_cache_with_options(locator, options)?;
        let selected_revision = self.resolve_revision(locator, &cache_root)?;
        self.materialize_revision_with_options(locator, &selected_revision, options)
    }
}

pub fn wrap_git_failure(
    action: &str,
    locator: &PackageLocator,
    detail: impl Into<String>,
) -> PackageError {
    PackageError::new(
        PackageErrorKind::InvalidInput,
        format!(
            "git dependency '{}' failed while trying to {action}: {}",
            locator.raw,
            detail.into()
        ),
    )
}

fn validate_git_repository_arg(
    repository: &str,
    locator: &PackageLocator,
) -> Result<(), PackageError> {
    if repository.is_empty()
        || repository.starts_with('-')
        || repository.chars().any(|ch| ch.is_control())
    {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "git dependency '{}' has unsafe repository argument '{}'",
                locator.raw, repository
            ),
        ));
    }
    Ok(())
}

fn validate_git_ref_arg(
    label: &str,
    value: &str,
    locator: &PackageLocator,
) -> Result<(), PackageError> {
    if value.is_empty()
        || value.starts_with('-')
        || value
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control())
    {
        return Err(PackageError::new(
            PackageErrorKind::InvalidInput,
            format!(
                "git dependency '{}' has invalid {label} selector '{}'",
                locator.raw, value
            ),
        ));
    }
    Ok(())
}

/// An exclusive lock on one repository's cache, held while it is cloned,
/// fetched, or cut into a revision, so fetches in different processes that
/// share a cache take turns. The kernel releases it if the holder dies.
struct RepositoryLock {
    _file: std::fs::File,
}

impl RepositoryLock {
    fn acquire(cache_root: &Path, locator: &PackageLocator) -> Result<Self, PackageError> {
        let mut path = cache_root.as_os_str().to_os_string();
        path.push(".lock");
        let path = PathBuf::from(path);
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|error| {
                wrap_git_failure(
                    "create git cache parent directories",
                    locator,
                    error.to_string(),
                )
            })?;
        }
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&path)
            .map_err(|error| {
                wrap_git_failure("open the repository lock", locator, error.to_string())
            })?;
        file.lock().map_err(|error| {
            wrap_git_failure("take the repository lock", locator, error.to_string())
        })?;
        Ok(Self { _file: file })
    }
}

/// Where a cache or a revision is assembled before it is published.
fn staging_path(target: &Path) -> PathBuf {
    let mut path = target.as_os_str().to_os_string();
    path.push(".partial");
    PathBuf::from(path)
}

/// Removes what a fetch that died mid-way left behind. Only called under the
/// repository lock, so no live fetch is writing it.
fn remove_stale_staging(staging: &Path, locator: &PackageLocator) -> Result<(), PackageError> {
    if staging.exists() {
        std::fs::remove_dir_all(staging).map_err(|error| {
            wrap_git_failure(
                "remove an interrupted fetch's leftovers",
                locator,
                error.to_string(),
            )
        })?;
    }
    Ok(())
}

/// Moves a finished staging directory into place with one rename, so a reader
/// finds the whole cache or revision or nothing.
fn publish(
    staging: &Path,
    target: &Path,
    locator: &PackageLocator,
    action: &str,
) -> Result<(), PackageError> {
    std::fs::rename(staging, target)
        .map_err(|error| wrap_git_failure(action, locator, error.to_string()))
}

/// A git call that works on `cwd` and on nothing else: a git hook, for one,
/// names its own repository in the environment.
fn git_command(cwd: Option<&Path>, args: &[&str]) -> Command {
    let mut command = Command::new("git");
    command.args(args);
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_COMMON_DIR",
        "GIT_INDEX_FILE",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_NAMESPACE",
        "GIT_PREFIX",
    ] {
        command.env_remove(name);
    }
    if let Some(cwd) = cwd {
        command.current_dir(cwd);
    }
    command
}

fn run_git(
    cwd: Option<&Path>,
    args: &[&str],
    locator: &PackageLocator,
    action: &str,
) -> Result<(), PackageError> {
    let mut command = git_command(cwd, args);
    let output = command
        .output()
        .map_err(|error| wrap_git_failure(action, locator, error.to_string()))?;
    if output.status.success() {
        return Ok(());
    }
    Err(wrap_git_failure(
        action,
        locator,
        git_output_detail(&output.stderr, &output.stdout),
    ))
}

fn run_git_capture(
    cwd: Option<&Path>,
    args: &[&str],
    locator: &PackageLocator,
    action: &str,
) -> Result<String, PackageError> {
    let mut command = git_command(cwd, args);
    let output = command
        .output()
        .map_err(|error| wrap_git_failure(action, locator, error.to_string()))?;
    if !output.status.success() {
        return Err(wrap_git_failure(
            action,
            locator,
            git_output_detail(&output.stderr, &output.stdout),
        ));
    }
    String::from_utf8(output.stdout)
        .map_err(|error| wrap_git_failure(action, locator, error.to_string()))
}

fn git_output_detail(stderr: &[u8], stdout: &[u8]) -> String {
    let stderr = String::from_utf8_lossy(stderr).trim().to_string();
    if !stderr.is_empty() {
        return stderr;
    }
    let stdout = String::from_utf8_lossy(stdout).trim().to_string();
    if !stdout.is_empty() {
        return stdout;
    }
    "git command failed without output".to_string()
}

#[cfg(test)]
mod tests {
    use super::{
        wrap_git_failure, PackageGitFetchOptions, PackageGitMaterialization,
        PackageGitSourceSession,
    };
    use crate::{parse_package_locator, PackageGitSelector, PackageGitTransport, PackageLocator};
    use std::path::{Path, PathBuf};
    use std::process::Command;

    #[test]
    fn git_source_session_plans_separate_cache_and_store_roots() {
        let session =
            PackageGitSourceSession::new("/tmp/demo/.fol/cache/git", "/tmp/demo/.fol/pkg/git");
        let locator = PackageLocator::git(
            "https://github.com/bresilla/logtiny.git#tag:v1",
            PackageGitTransport::Https,
            "https://github.com/bresilla/logtiny.git",
            PackageGitSelector {
                branch: None,
                tag: Some("v1".to_string()),
                rev: None,
                hash: None,
            },
        );

        let materialization = session
            .plan_materialization(&locator, "abc123")
            .expect("git materialization plan should succeed");

        assert_eq!(
            materialization.cache_root,
            PathBuf::from("/tmp/demo/.fol/cache/git/github.com/bresilla/logtiny.git")
        );
        assert_eq!(
            materialization.store_root,
            PathBuf::from("/tmp/demo/.fol/pkg/git/github.com/bresilla/logtiny/rev_abc123")
        );
        assert_eq!(materialization.selected_revision, "abc123");
    }

    #[test]
    fn git_source_session_rejects_non_git_locators() {
        let session =
            PackageGitSourceSession::new("/tmp/demo/.fol/cache/git", "/tmp/demo/.fol/pkg/git");
        let locator = parse_package_locator("org/core").expect("store locator should parse");

        let error = session
            .plan_materialization(&locator, "abc123")
            .expect_err("non-git locators should be rejected");

        assert!(error.message().contains("requires a git locator"));
    }

    #[test]
    fn wrapped_git_failures_keep_locator_context() {
        let locator = parse_package_locator("git@github.com:bresilla/logtiny.git")
            .expect("git locator should parse");

        let error = wrap_git_failure("fetch", &locator, "network timeout");

        assert!(error.message().contains(
            "git dependency 'git@github.com:bresilla/logtiny.git' failed while trying to fetch"
        ));
        assert!(error.message().contains("network timeout"));
    }

    #[test]
    fn git_source_session_clones_fetches_and_materializes_selected_revisions() {
        let temp_root = temp_root("materialize");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");

        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!("git+file://{}", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector::default(),
        );

        let materialization = session
            .materialize_selected_revision(&locator)
            .expect("materialization should succeed");

        assert!(materialization.cache_root.is_dir());
        assert!(materialization.store_root.is_dir());
        assert!(materialization.store_root.join("build.fol").is_file());
        assert!(!materialization.selected_revision.trim().is_empty());

        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn default_git_revision_follows_remote_tip_and_head_branch() {
        let root = temp_root("default_head_refresh");
        let remote = root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let session = PackageGitSourceSession::new(root.join("cache"), root.join("store"));
        let locator = parse_package_locator(&format!("git+file://{}", remote.display())).unwrap();
        let first = session.materialize_selected_revision(&locator).unwrap();
        let change = |value| {
            std::fs::write(
                remote.join("src/lib.fol"),
                format!("var[exp] level: int = {value};\n"),
            )
            .unwrap();
            git(&remote, &["add", "src/lib.fol"]);
            git(
                &remote,
                &["commit", "--no-gpg-sign", "-m", "test: advance provider"],
            );
            git_output(&remote, &["rev-parse", "HEAD"])
                .trim()
                .to_owned()
        };
        let tip = change(2);
        let refresh = PackageGitFetchOptions {
            offline: false,
            refresh: true,
        };
        assert_eq!(
            session
                .materialize_selected_revision_with_options(&locator, refresh)
                .unwrap()
                .selected_revision,
            tip
        );
        git(&remote, &["checkout", "-b", "alternate"]);
        let default = change(3);
        let latest = session
            .materialize_selected_revision_with_options(&locator, refresh)
            .unwrap();
        assert_eq!(latest.selected_revision, default);
        assert_ne!(first.store_root, latest.store_root);
        let offline = root.join("offline-remote");
        std::fs::rename(&remote, offline).unwrap();
        let options = PackageGitFetchOptions {
            offline: true,
            refresh: false,
        };
        assert_eq!(
            session
                .materialize_selected_revision_with_options(&locator, options)
                .unwrap()
                .selected_revision,
            default
        );
        assert_eq!(
            session
                .materialize_revision_with_options(&locator, &first.selected_revision, options)
                .unwrap()
                .store_root,
            first.store_root
        );
    }

    /// A fetch killed mid-checkout leaves a staging directory, never a
    /// half-written revision; the next fetch clears it and publishes whole.
    #[test]
    fn an_interrupted_fetch_leaves_no_partial_revision() {
        let temp_root = temp_root("interrupted");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!("git+file://{}", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector::default(),
        );
        let revision = git_output(&remote, &["rev-parse", "HEAD"]);
        let planned = PackageGitMaterialization::new(
            &temp_root.join("cache"),
            &temp_root.join("store"),
            locator.clone(),
            revision.trim(),
        );
        let leftover = super::staging_path(&planned.store_root);
        std::fs::create_dir_all(leftover.join("half")).expect("leftover staging");

        let materialization = session
            .materialize_revision_with_options(
                &locator,
                revision.trim(),
                PackageGitFetchOptions::default(),
            )
            .expect("materialization should succeed");

        assert!(materialization.store_root.join("build.fol").is_file());
        assert!(!leftover.exists(), "the dead fetch's staging is cleared");
        assert!(!materialization.store_root.join("half").exists());
    }

    /// Two fetches of one revision into one shared cache and store, at once:
    /// both succeed and the revision is published exactly once.
    #[test]
    fn concurrent_fetches_into_a_shared_store_take_turns() {
        let temp_root = temp_root("concurrent");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let cache = temp_root.join("cache");
        let store = temp_root.join("store");
        let locator = PackageLocator::git(
            format!("git+file://{}", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector::default(),
        );

        let fetchers: Vec<_> = (0..4)
            .map(|_| {
                let session = PackageGitSourceSession::new(cache.clone(), store.clone());
                let locator = locator.clone();
                std::thread::spawn(move || session.materialize_selected_revision(&locator))
            })
            .collect();
        let roots: Vec<_> = fetchers
            .into_iter()
            .map(|fetcher| {
                fetcher
                    .join()
                    .expect("fetcher thread")
                    .expect("every concurrent fetch should succeed")
                    .store_root
            })
            .collect();

        assert!(roots.windows(2).all(|pair| pair[0] == pair[1]));
        assert!(roots[0].join("build.fol").is_file());
        assert!(!super::staging_path(&roots[0]).exists());
    }

    #[test]
    fn git_source_session_verifies_branch_plus_hash_selectors() {
        let temp_root = temp_root("branch_hash");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let expected_revision = git_output(&remote, &["rev-parse", "HEAD"]);

        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!(
                "git+file://{}#branch:main#hash:{}",
                remote.display(),
                expected_revision
            ),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector {
                branch: Some("main".to_string()),
                tag: None,
                rev: None,
                hash: Some(expected_revision.clone()),
            },
        );

        let materialization = session
            .materialize_selected_revision(&locator)
            .expect("branch plus hash materialization should succeed");

        assert_eq!(materialization.selected_revision, expected_revision);
        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn git_source_session_verifies_tag_selectors() {
        let temp_root = temp_root("tag");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let expected_revision = git_output(&remote, &["rev-parse", "HEAD"]);

        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!("git+file://{}#tag:v0.1.0", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector {
                branch: None,
                tag: Some("v0.1.0".to_string()),
                rev: None,
                hash: None,
            },
        );

        let materialization = session
            .materialize_selected_revision(&locator)
            .expect("tag materialization should succeed");

        assert_eq!(materialization.selected_revision, expected_revision);
        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn the_cache_follows_moved_and_deleted_tags_and_keeps_pinned_commits() {
        let temp_root = temp_root("moved_tags");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let first = git_output(&remote, &["rev-parse", "HEAD"]);
        let locator = parse_package_locator(&format!("git+file://{}", remote.display())).unwrap();
        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let sync = || {
            let cache = session.sync_source_cache_with_options(&locator, Default::default());
            session.list_tags(&locator, &cache.unwrap()).unwrap()
        };
        git(&remote, &["tag", "v0.1.1"]);
        assert_eq!(sync(), ["v0.1.0", "v0.1.1"]);

        git(&remote, &["tag", "-d", "v0.1.1"]);
        git(&remote, &["checkout", "--orphan", "again"]);
        git(&remote, &["commit", "--no-gpg-sign", "-m", "test: rewrite"]);
        git(&remote, &["branch", "-D", "main"]);
        git(&remote, &["tag", "-f", "v0.1.0"]);
        assert_eq!(sync(), ["v0.1.0"]);
        let moved = session.cached_tag_revision(&locator, "v0.1.0");
        assert_eq!(moved, Some(git_output(&remote, &["rev-parse", "HEAD"])));

        git(
            &remote,
            &["config", "uploadpack.allowAnySHA1InWant", "true"],
        );
        std::fs::remove_dir_all(temp_root.join("cache")).unwrap();
        let pinned = session
            .materialize_revision_with_options(&locator, &first, Default::default())
            .expect("a commit without a branch or tag is still there");
        assert_eq!(pinned.selected_revision, first);
    }

    #[test]
    fn an_edited_checkout_is_restored() {
        let temp_root = temp_root("edited");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");
        let locator = parse_package_locator(&format!("git+file://{}", remote.display())).unwrap();
        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let made = session.materialize_selected_revision(&locator).unwrap();
        let restore = || session.restore_checkout(&locator, &made.selected_revision);
        assert!(!restore().unwrap());

        let source = made.store_root.join("src/lib.fol");
        let original = std::fs::read_to_string(&source).unwrap();
        std::fs::write(&source, "edited").unwrap();
        std::fs::write(made.store_root.join("src/extra.fol"), "extra").unwrap();
        assert!(restore().unwrap());
        assert_eq!(std::fs::read_to_string(&source).unwrap(), original);
        assert!(!made.store_root.join("src/extra.fol").exists());
        assert!(!restore().unwrap());
    }

    #[test]
    fn git_source_session_rejects_hash_mismatches() {
        let temp_root = temp_root("hash_mismatch");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");

        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!("git+file://{}#branch:main#hash:deadbeef", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector {
                branch: Some("main".to_string()),
                tag: None,
                rev: None,
                hash: Some("deadbeef".to_string()),
            },
        );

        let error = session
            .materialize_selected_revision(&locator)
            .expect_err("mismatched hash should fail");

        assert!(error
            .message()
            .contains("does not match required hash 'deadbeef'"));
        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn offline_git_source_session_requires_a_warm_cache() {
        let temp_root = temp_root("offline");
        let remote = temp_root.join("remote");
        create_package_repo(&remote, "0.1.0");

        let session =
            PackageGitSourceSession::new(temp_root.join("cache"), temp_root.join("store"));
        let locator = PackageLocator::git(
            format!("git+file://{}", remote.display()),
            PackageGitTransport::Git,
            format!("file://{}", remote.display()),
            PackageGitSelector::default(),
        );

        let error = session
            .materialize_selected_revision_with_options(
                &locator,
                PackageGitFetchOptions {
                    offline: true,
                    refresh: false,
                },
            )
            .expect_err("offline materialization should require a warm cache");

        assert!(error.message().contains("offline git cache"));
        std::fs::remove_dir_all(temp_root).ok();
    }

    #[test]
    fn resolve_revision_rejects_option_like_selectors() {
        let temp_root = temp_root("reject_option_rev");
        let cache = temp_root.join("cache");
        let store = temp_root.join("store");
        let session = PackageGitSourceSession::new(&cache, &store);
        let mut locator = crate::parse_package_locator("https://github.com/bresilla/logtiny.git")
            .expect("valid locator");
        locator.git.as_mut().expect("git locator").selector.rev = Some("--all".to_string());
        let err = session
            .resolve_revision(&locator, &cache)
            .expect_err("rev='--all' must be rejected");
        assert!(err.message().contains("invalid rev selector"));
    }

    fn temp_root(label: &str) -> fol_testkit::TempFixture {
        fol_testkit::TempFixture::new(&format!("fol_package_git_{label}"))
    }

    fn create_package_repo(root: &Path, version: &str) {
        std::fs::create_dir_all(root.join("src")).expect("package repo should be creatable");
        std::fs::write(
            root.join("build.fol"),
            format!(
                "pro[] build(): non = {{\n    var build = .build();\n    build.meta({{ name = \"logtiny\", version = \"{version}\" }});\n}}\n"
            ),
        )
            .expect("package build should be writable");
        std::fs::write(root.join("src/lib.fol"), "var[exp] level: int = 1\n")
            .expect("package source should be writable");

        git(root, &["init"]);
        git(root, &["branch", "-M", "main"]);
        git(root, &["config", "user.name", "FOL"]);
        git(root, &["config", "user.email", "fol@example.com"]);
        git(root, &["add", "."]);
        git(
            root,
            &["commit", "--no-gpg-sign", "-m", "test: seed fixture"],
        );
        git(root, &["tag", "v0.1.0"]);
    }

    fn git(root: &Path, args: &[&str]) {
        let status = Command::new("git")
            .args(args)
            .current_dir(root)
            .status()
            .expect("git command should run");
        assert!(status.success(), "git {:?} should succeed", args);
    }

    fn git_output(root: &Path, args: &[&str]) -> String {
        let output = Command::new("git")
            .args(args)
            .current_dir(root)
            .output()
            .expect("git command should run");
        assert!(output.status.success(), "git {:?} should succeed", args);
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    }
}
