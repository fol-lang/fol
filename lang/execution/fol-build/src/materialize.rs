//! Executing an action graph.
//!
//! Everything here exists to make one guarantee: a build either publishes a
//! complete, correct output tree or publishes nothing. Two failures motivate
//! that. A build interrupted halfway used to leave a partial tree that the next
//! run treated as finished, and two parallel builds sharing an output directory
//! could delete each other's work mid-run.
//!
//! The shape is: work in a per-plan temporary directory, hold a lock for the
//! duration, and rename into place at the end. A rename within one filesystem
//! is atomic, so a reader sees the old tree or the new one and never a half-
//! written mixture.

use crate::action::{BuildAction, BuildActionPayload};
use crate::action_graph::{canonical_relative_path, BuildActionGraph};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug)]
pub enum MaterializeError {
    /// The graph did not pass validation, so nothing was attempted.
    Invalid(Vec<crate::action_graph::ActionValidationError>),
    /// Another process holds the lock for this plan.
    Locked {
        path: PathBuf,
    },
    /// A tool exited successfully and did not write an output it declared.
    ///
    /// A silent version of this is worse than a crash: the build reports
    /// success and a later step reads a stale file or fails far from the cause.
    DeclaredOutputMissing {
        action: String,
        path: String,
    },
    /// A tool may not be run: dependency-provided, or not an absolute path.
    ToolRefused {
        action: String,
        reason: crate::action_trust::ToolTrustError,
    },
    /// A tool exited with a failing status.
    ToolFailed {
        action: String,
        status: String,
        stderr: String,
    },
    Io {
        context: String,
        error: String,
    },
    /// A compile, codegen, or run action failed in its executor.
    DelegatedActionFailed {
        action: String,
        error: String,
    },
}

impl std::fmt::Display for MaterializeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Invalid(errors) => {
                write!(f, "the action graph is invalid and was not executed:")?;
                for error in errors {
                    write!(f, "\n  {error}")?;
                }
                Ok(())
            }
            Self::Locked { path } => write!(
                f,
                "another build of this package is still running (it holds '{}')",
                path.display()
            ),
            Self::DeclaredOutputMissing { action, path } => write!(
                f,
                "action '{action}' succeeded without producing its declared output '{path}'"
            ),
            Self::ToolRefused { action, reason } => {
                write!(f, "action '{action}' cannot run: {reason}")
            }
            Self::ToolFailed {
                action,
                status,
                stderr,
            } => write!(f, "action '{action}' failed ({status}): {stderr}"),
            Self::Io { context, error } => write!(f, "{context}: {error}"),
            Self::DelegatedActionFailed { action, error } => {
                write!(f, "action '{action}' failed: {error}")
            }
        }
    }
}

impl std::error::Error for MaterializeError {}

fn io<T>(context: &str, result: std::io::Result<T>) -> Result<T, MaterializeError> {
    result.map_err(|error| MaterializeError::Io {
        context: context.to_string(),
        error: error.to_string(),
    })
}

/// A lock held for the duration of one materialization.
///
/// The lock is the kernel's exclusive file lock on `<plan>.lock`, not the
/// file's existence. The kernel drops it when the holder exits by any route --
/// a panic, Ctrl-C, SIGKILL, the OOM killer -- so a dead build can never wedge
/// the next one. The file itself stays: deleting it while another process
/// holds it open would let two builds lock two different files of one name.
#[derive(Debug)]
pub struct MaterializeLock {
    /// Held open for as long as the lock is held; unlocked and closed on drop.
    _file: fs::File,
}

impl Drop for MaterializeLock {
    fn drop(&mut self) {
        let _ = self._file.unlock();
    }
}

impl MaterializeLock {
    pub fn acquire(root: &Path, plan_identity: &str) -> Result<Self, MaterializeError> {
        io(
            &format!("creating the build directory '{}'", root.display()),
            fs::create_dir_all(root),
        )?;
        let path = root.join(format!("{plan_identity}.lock"));
        let mut file = io(
            &format!("opening the build lock '{}'", path.display()),
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&path),
        )?;
        match file.try_lock() {
            Ok(()) => {}
            Err(fs::TryLockError::WouldBlock) => return Err(MaterializeError::Locked { path }),
            Err(fs::TryLockError::Error(error)) => {
                return Err(MaterializeError::Io {
                    context: "acquiring the materialization lock".to_string(),
                    error: error.to_string(),
                })
            }
        }
        // Recorded so a held lock can be attributed to a process.
        use std::io::{Seek, Write};
        let _ = file.set_len(0);
        let _ = file.seek(std::io::SeekFrom::Start(0));
        let _ = writeln!(file, "{}", std::process::id());
        Ok(Self { _file: file })
    }
}

/// How long a build waits for another one that holds a lock it needs.
const LOCK_PATIENCE: std::time::Duration = std::time::Duration::from_secs(600);

/// Repeats `operation` for as long as another build holds its lock.
pub fn wait_while_locked<T>(
    mut operation: impl FnMut() -> Result<T, MaterializeError>,
) -> Result<T, MaterializeError> {
    let started = std::time::Instant::now();
    loop {
        match operation() {
            Err(MaterializeError::Locked { .. }) if started.elapsed() < LOCK_PATIENCE => {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            finished => return finished,
        }
    }
}

/// What one materialization produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MaterializeReport {
    /// Actions executed, in the order they ran.
    pub executed: Vec<String>,
    /// Every produced path, relative to the published root, with its identity.
    pub outputs: BTreeMap<String, String>,
    /// Where the finished tree was published.
    pub published_root: PathBuf,
}

/// Supplies the operations the graph declares but `fol-build` cannot perform.
///
/// Compilation lives in `fol-backend`, which depends on this crate, so the
/// materializer cannot call it directly without inverting the layering. It
/// delegates instead: the graph still owns the action, its declared inputs and
/// outputs, its position in the order, the trust policy, and the
/// missing-output rule. Only the *how* of compiling is supplied from outside.
///
/// This is what closes the backend-only side channel: before it, compilation
/// happened beside the graph and the graph knew nothing about it.
pub trait ActionExecutor {
    /// Compile one artifact.
    fn compile(&mut self, artifact: &str, staging: &Path) -> Result<(), String>;

    /// Run a code generator.
    fn codegen(&mut self, generator: &str, args: &[String], staging: &Path) -> Result<(), String>;

    /// Execute a produced binary.
    fn run(&mut self, artifact: &str, args: &[String], staging: &Path) -> Result<(), String>;
}

/// An executor that performs none of the delegated operations.
///
/// Used by callers that only materialize file actions. A declared `Compile`
/// still has its output checked, so a graph that expects a binary from this
/// executor fails rather than reporting success.
#[derive(Debug, Default)]
pub struct NoDelegatedActions;

impl ActionExecutor for NoDelegatedActions {
    fn compile(&mut self, _artifact: &str, _staging: &Path) -> Result<(), String> {
        Ok(())
    }

    fn codegen(
        &mut self,
        _generator: &str,
        _args: &[String],
        _staging: &Path,
    ) -> Result<(), String> {
        Ok(())
    }

    fn run(&mut self, _artifact: &str, _args: &[String], _staging: &Path) -> Result<(), String> {
        Ok(())
    }
}

/// Execute a graph and publish its outputs atomically.
///
/// `requested` limits execution to one step's closure. An empty slice runs
/// everything.
pub fn materialize(
    graph: &BuildActionGraph,
    roots: &[&str],
    requested: &[crate::action::BuildActionId],
    workspace: &Path,
    published_root: &Path,
) -> Result<MaterializeReport, MaterializeError> {
    materialize_with(
        graph,
        roots,
        requested,
        workspace,
        published_root,
        &mut NoDelegatedActions,
    )
}

/// Execute a graph, delegating compile, codegen, and run to `executor`.
pub fn materialize_with(
    graph: &BuildActionGraph,
    roots: &[&str],
    requested: &[crate::action::BuildActionId],
    workspace: &Path,
    published_root: &Path,
    executor: &mut dyn ActionExecutor,
) -> Result<MaterializeReport, MaterializeError> {
    let errors = graph.validate(roots);
    if !errors.is_empty() {
        return Err(MaterializeError::Invalid(errors));
    }

    let order = if requested.is_empty() {
        graph
            .execution_order()
            .map_err(|cycle| MaterializeError::Io {
                context: "ordering actions".to_string(),
                error: cycle,
            })?
    } else {
        graph
            .closure_for(requested)
            .map_err(|cycle| MaterializeError::Io {
                context: "ordering actions".to_string(),
                error: cycle,
            })?
    };

    let plan_identity = graph_identity(graph, &order);
    let published_lock_key = published_root_lock_key(published_root)?;
    let lock_root = workspace.join(".fol/locks");
    let _published_lock = MaterializeLock::acquire(&lock_root, &published_lock_key)?;
    let _lock = MaterializeLock::acquire(&lock_root, &plan_identity)?;

    let staging = workspace.join(".fol/staging").join(&plan_identity);
    if let Ok(meta) = fs::symlink_metadata(&staging) {
        if meta.file_type().is_dir() {
            io(
                "clearing a stale staging tree",
                fs::remove_dir_all(&staging),
            )?;
        } else {
            io("clearing a stale staging entry", fs::remove_file(&staging))?;
        }
    }
    io("creating the staging tree", fs::create_dir_all(&staging))?;

    let mut report = MaterializeReport {
        executed: Vec::new(),
        outputs: BTreeMap::new(),
        published_root: published_root.to_path_buf(),
    };

    for id in order {
        let Some(action) = graph.action(id) else {
            continue;
        };
        run_action(action, workspace, &staging, executor)?;
        for output in &action.outputs {
            let relative =
                canonical_relative_path(&output.path).map_err(|reason| MaterializeError::Io {
                    context: format!("action '{}' output '{}'", action.name, output.path),
                    error: reason,
                })?;
            let produced = staging.join(&relative);
            if !produced.exists() {
                return Err(MaterializeError::DeclaredOutputMissing {
                    action: action.name.clone(),
                    path: output.path.clone(),
                });
            }
            ensure_no_symlink_escape(&staging, &produced)?;
            let contents = io("reading a produced output", fs::read(&produced))?;
            report.outputs.insert(relative, digest(&contents));
        }
        report.executed.push(action.name.clone());
    }

    publish(&staging, published_root)?;
    Ok(report)
}

/// Move the staged tree into place, replacing any previous one.
///
/// The previous tree is moved aside first and removed only after the new one is
/// in place, so an interruption leaves one complete tree rather than none.
fn publish(staging: &Path, published_root: &Path) -> Result<(), MaterializeError> {
    if let Some(parent) = published_root.parent() {
        io(
            "creating the publication parent",
            fs::create_dir_all(parent),
        )?;
    }
    let previous = previous_tree_path(published_root);
    if let Ok(meta) = fs::symlink_metadata(&previous) {
        if meta.file_type().is_dir() {
            io(
                "clearing a stale previous tree",
                fs::remove_dir_all(&previous),
            )?;
        } else {
            io(
                "clearing a stale previous entry",
                fs::remove_file(&previous),
            )?;
        }
    }
    let had_previous = fs::symlink_metadata(published_root).is_ok();
    if had_previous {
        io(
            "moving the previous tree aside",
            fs::rename(published_root, &previous),
        )?;
    }
    match fs::rename(staging, published_root) {
        Ok(()) => {
            if had_previous {
                if fs::symlink_metadata(&previous)
                    .map(|meta| meta.file_type().is_dir())
                    .unwrap_or(false)
                {
                    let _ = fs::remove_dir_all(&previous);
                } else {
                    let _ = fs::remove_file(&previous);
                }
            }
            Ok(())
        }
        Err(error) => {
            // Put the old tree back rather than leaving nothing published.
            if had_previous {
                let _ = fs::rename(&previous, published_root);
            }
            Err(MaterializeError::Io {
                context: "publishing the staged tree".to_string(),
                error: error.to_string(),
            })
        }
    }
}

/// The sibling path a superseded published tree is moved to.
///
/// Built by appending to the final component. `Path::with_extension` would
/// *replace* one instead: a root named `app.debug` becomes `app.previous`,
/// which collides with what `app.release` would compute, and `publish` removes
/// that path -- so one build's publication could delete the tree another build
/// was holding as its rollback copy.
fn previous_tree_path(published_root: &Path) -> PathBuf {
    let mut name = published_root
        .file_name()
        .map(|name| name.to_os_string())
        .unwrap_or_else(|| std::ffi::OsString::from("published"));
    name.push(".fol-previous");
    published_root.with_file_name(name)
}

fn run_action(
    action: &BuildAction,
    workspace: &Path,
    staging: &Path,
    executor: &mut dyn ActionExecutor,
) -> Result<(), MaterializeError> {
    match &action.payload {
        BuildActionPayload::Write { contents } => {
            let target = staged_output(action, staging)?;
            write_file_checked(staging, &target, contents.as_bytes())
        }
        BuildActionPayload::Copy { source } => {
            let relative =
                canonical_relative_path(source).map_err(|reason| MaterializeError::Io {
                    context: format!("action '{}' source '{source}'", action.name),
                    error: reason,
                })?;
            let staged = staging.join(&relative);
            let (source_root, from) = if fs::symlink_metadata(&staged).is_ok() {
                (staging, staged)
            } else {
                (workspace, workspace.join(&relative))
            };
            let canonical_source_root =
                io("resolving copy source root", fs::canonicalize(source_root))?;
            let canonical_from = io("resolving copy source", fs::canonicalize(&from))?;
            if !canonical_from.starts_with(&canonical_source_root) {
                return Err(MaterializeError::Io {
                    context: format!("copy source {}", from.display()),
                    error: format!(
                        "resolves to {}, which is outside {}",
                        canonical_from.display(),
                        canonical_source_root.display()
                    ),
                });
            }
            let contents = io("reading a copy source", fs::read(&canonical_from))?;
            let target = staged_output(action, staging)?;
            write_file_checked(staging, &target, &contents)
        }
        BuildActionPayload::Install { destination, .. } => {
            // The install reads its single input and places it at the
            // destination inside the staged tree.
            let Some(input) = action.inputs.first() else {
                return Err(MaterializeError::Io {
                    context: format!("action '{}'", action.name),
                    error: "an install action must declare the output it installs".to_string(),
                });
            };
            let relative =
                canonical_relative_path(&input.path).map_err(|reason| MaterializeError::Io {
                    context: format!("action '{}' input '{}'", action.name, input.path),
                    error: reason,
                })?;
            let from = staging.join(&relative);
            let contents = io("reading an install source", fs::read(&from))?;
            let destination =
                canonical_relative_path(destination).map_err(|reason| MaterializeError::Io {
                    context: format!("action '{}' destination", action.name),
                    error: reason,
                })?;
            write_file_checked(staging, &staging.join(destination), &contents)
        }
        BuildActionPayload::SystemTool {
            tool,
            args,
            env,
            capture_stdout,
        } => run_tool(action, staging, tool, args, env, capture_stdout.as_deref()),
        BuildActionPayload::Compile { artifact } => {
            executor.compile(artifact, staging).map_err(|error| {
                MaterializeError::DelegatedActionFailed {
                    action: action.name.clone(),
                    error,
                }
            })
        }
        BuildActionPayload::Codegen { generator, args } => executor
            .codegen(generator, args, staging)
            .map_err(|error| MaterializeError::DelegatedActionFailed {
                action: action.name.clone(),
                error,
            }),
        BuildActionPayload::Run { artifact, args } => executor
            .run(artifact, args, staging)
            .map_err(|error| MaterializeError::DelegatedActionFailed {
                action: action.name.clone(),
                error,
            }),
    }
}

fn run_tool(
    action: &BuildAction,
    staging: &Path,
    tool: &str,
    args: &[String],
    env: &[(String, String)],
    capture_stdout: Option<&str>,
) -> Result<(), MaterializeError> {
    // Checked here rather than at declaration time so no path can reach an
    // exec without passing the policy.
    crate::action_trust::check_tool_is_runnable(tool, crate::action_trust::ToolProvenance::System)
        .map_err(|reason| MaterializeError::ToolRefused {
            action: action.name.clone(),
            reason,
        })?;

    let mut command = std::process::Command::new(tool);
    command.args(args).current_dir(staging);
    for (name, value) in env {
        command.env(name, value);
    }
    let output = io("launching a build tool", command.output())?;
    if !output.status.success() {
        return Err(MaterializeError::ToolFailed {
            action: action.name.clone(),
            status: output.status.to_string(),
            stderr: String::from_utf8_lossy(&output.stderr).trim().to_string(),
        });
    }
    if let Some(path) = capture_stdout {
        let relative = canonical_relative_path(path).map_err(|reason| MaterializeError::Io {
            context: format!("action '{}' stdout capture", action.name),
            error: reason,
        })?;
        write_file_checked(staging, &staging.join(relative), &output.stdout)?;
    }
    Ok(())
}

fn staged_output(action: &BuildAction, staging: &Path) -> Result<PathBuf, MaterializeError> {
    let Some(output) = action.outputs.first() else {
        return Err(MaterializeError::Io {
            context: format!("action '{}'", action.name),
            error: "the action declares no output to write".to_string(),
        });
    };
    let relative =
        canonical_relative_path(&output.path).map_err(|reason| MaterializeError::Io {
            context: format!("action '{}' output '{}'", action.name, output.path),
            error: reason,
        })?;
    Ok(staging.join(relative))
}

fn write_file_checked(root: &Path, path: &Path, contents: &[u8]) -> Result<(), MaterializeError> {
    ensure_no_symlink_escape(root, path)?;
    write_file(path, contents)
}

fn write_file(path: &Path, contents: &[u8]) -> Result<(), MaterializeError> {
    if let Some(parent) = path.parent() {
        io("creating an output directory", fs::create_dir_all(parent))?;
    }
    io("writing an output", fs::write(path, contents))
}

/// Refuse a path that reaches outside `root` through a symlink.
///
/// The string check in `action_graph` cannot see this: `out/link/file` is a
/// well-formed relative path, and whether it escapes depends on what `out/link`
/// points at on disk. Writing through such a link would put build output
/// anywhere the link aims, so the check happens against the real filesystem,
/// just before the write.
fn published_root_lock_key(published_root: &Path) -> Result<String, MaterializeError> {
    let absolute = io(
        "normalizing the publication root",
        std::path::absolute(published_root),
    )?;
    let mut tail = Vec::new();
    let mut existing = if let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name())
    {
        tail.push(name.to_os_string());
        parent.to_path_buf()
    } else {
        absolute
    };
    while fs::symlink_metadata(&existing).is_err() {
        let Some(name) = existing.file_name() else {
            break;
        };
        tail.push(name.to_os_string());
        match existing.parent() {
            Some(parent) => existing = parent.to_path_buf(),
            None => break,
        }
    }
    let mut canonical = existing.canonicalize().unwrap_or(existing);
    for component in tail.into_iter().rev() {
        canonical.push(component);
    }
    Ok(format!(
        "publish-{}",
        digest(canonical.to_string_lossy().as_bytes())
    ))
}

fn ensure_no_symlink_escape(root: &Path, path: &Path) -> Result<(), MaterializeError> {
    let canonical_root = io("resolving the staging root", fs::canonicalize(root))?;

    let mut existing = path.to_path_buf();
    loop {
        match fs::symlink_metadata(&existing) {
            Ok(meta) => {
                let resolved = fs::canonicalize(&existing).map_err(|error| {
                    if meta.file_type().is_symlink() {
                        MaterializeError::Io {
                            context: format!("output path {}", path.display()),
                            error: format!(
                                "crosses a broken symlink at {}: {error}",
                                existing.display()
                            ),
                        }
                    } else {
                        MaterializeError::Io {
                            context: "resolving an output path".to_string(),
                            error: error.to_string(),
                        }
                    }
                })?;
                if resolved.starts_with(&canonical_root) {
                    return Ok(());
                }
                return Err(MaterializeError::Io {
                    context: format!("output path {}", path.display()),
                    error: format!(
                        "resolves to {}, which is outside the staging root {}",
                        resolved.display(),
                        canonical_root.display()
                    ),
                });
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => match existing.parent() {
                Some(parent) => existing = parent.to_path_buf(),
                None => return Ok(()),
            },
            Err(error) => {
                return Err(MaterializeError::Io {
                    context: "inspecting an output path".to_string(),
                    error: error.to_string(),
                });
            }
        }
    }
}

/// The identity of one materialization: every action that will run, in order.
fn graph_identity(graph: &BuildActionGraph, order: &[crate::action::BuildActionId]) -> String {
    let actions: Vec<&BuildAction> = order.iter().filter_map(|id| graph.action(*id)).collect();
    // One read per distinct tool, not one per action: a plan that compiles
    // forty files invokes one compiler forty times.
    let mut digests: std::collections::BTreeMap<String, String> = std::collections::BTreeMap::new();
    for action in &actions {
        let Some(tool) = action.tool_path() else {
            continue;
        };
        if digests.contains_key(tool) {
            continue;
        }
        if let Some(content) =
            crate::action_trust::fingerprint_tool(std::path::Path::new(tool), &[]).content_digest
        {
            digests.insert(tool.to_string(), content);
        }
    }
    let rendered = actions
        .iter()
        .map(|action| action.cache_identity_with_tools(&digests))
        .collect::<Vec<_>>()
        .join("\u{1f}");
    digest(rendered.as_bytes())
}

fn digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

#[cfg(test)]
pub(crate) mod tests_support {
    /// A no-op tool by absolute path. The trust policy refuses a bare name,
    /// because it would resolve through `PATH` at execution time.
    pub(crate) fn absolute_true() -> String {
        for candidate in ["/bin/true", "/usr/bin/true"] {
            if std::path::Path::new(candidate).exists() {
                return candidate.to_string();
            }
        }
        // NixOS has neither path; its `true` lives on PATH. Resolving it here,
        // once, still hands the tool an absolute path.
        std::env::var_os("PATH")
            .into_iter()
            .flat_map(|path| std::env::split_paths(&path).collect::<Vec<_>>())
            .map(|dir| dir.join("true"))
            .find(|candidate| candidate.is_file())
            .and_then(|candidate| candidate.to_str().map(str::to_string))
            .expect("no `true` on PATH or at /bin or /usr/bin")
    }

    pub(crate) fn fixture(label: &str) -> fol_testkit::TempFixture {
        fol_testkit::TempFixture::new(&format!("fol_materialize_{label}"))
    }
}

#[cfg(test)]
mod tests {
    use super::tests_support::*;
    use super::*;
    use crate::action::{BuildActionInput, BuildActionOutput, BuildActionPayload};
    use crate::plan::OutputRole;

    fn write_action(
        graph: &mut BuildActionGraph,
        name: &str,
        path: &str,
        contents: &str,
    ) -> crate::action::BuildActionId {
        let id = graph.add_action(
            name,
            BuildActionPayload::Write {
                contents: contents.to_string(),
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: path.to_string(),
                role: OutputRole::Object,
            });
        id
    }

    #[test]
    fn declared_files_are_created_and_published() {
        let root = fixture("write");
        let mut graph = BuildActionGraph::new();
        write_action(
            &mut graph,
            "gen",
            "out/generated.fol",
            "fun[] main(): non = {};\n",
        );

        let published = root.path().join("published");
        let report = materialize(&graph, &["out"], &[], root.path(), &published)
            .expect("a valid graph should materialize");

        assert_eq!(report.executed, vec!["gen".to_string()]);
        let produced = published.join("out/generated.fol");
        assert!(produced.is_file(), "the declared file was not published");
        assert_eq!(
            fs::read_to_string(&produced).unwrap(),
            "fun[] main(): non = {};\n"
        );
        assert!(report.outputs.contains_key("out/generated.fol"));
    }

    #[test]
    fn copy_and_install_place_their_files() {
        let root = fixture("copy_install");
        fs::create_dir_all(root.path().join("src")).unwrap();
        fs::write(root.path().join("src/seed.txt"), b"seed").unwrap();

        let mut graph = BuildActionGraph::new();
        graph.declare_source("src/seed.txt");
        let copy = graph.add_action(
            "copy-seed",
            BuildActionPayload::Copy {
                source: "src/seed.txt".to_string(),
            },
        );
        graph
            .action_mut(copy)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/seed.txt".to_string(),
                role: OutputRole::Object,
            });

        let install = graph.add_action(
            "install-seed",
            BuildActionPayload::Install {
                source_role: OutputRole::Object,
                destination: "install/seed.txt".to_string(),
            },
        );
        graph
            .action_mut(install)
            .unwrap()
            .inputs
            .push(BuildActionInput {
                path: "out/seed.txt".to_string(),
                produced_by: Some(copy),
            });
        graph
            .action_mut(install)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "install/seed.txt".to_string(),
                role: OutputRole::Object,
            });

        let published = root.path().join("published");
        materialize(&graph, &["out", "install"], &[], root.path(), &published)
            .expect("copy and install should materialize");

        assert_eq!(
            fs::read_to_string(published.join("install/seed.txt")).unwrap(),
            "seed"
        );
    }

    /// A copy whose source was produced by an earlier action reads the
    /// produced file, not a workspace file of the same name.
    ///
    /// Reading the workspace copy would silently use a stale version when both
    /// exist, and fail outright when only the produced one does.
    #[test]
    fn a_copy_reads_a_produced_source_rather_than_a_stale_workspace_file() {
        let root = fixture("copy_produced");
        fs::create_dir_all(root.path().join("out")).unwrap();
        // A stale workspace file at the same relative path as the produced one.
        fs::write(root.path().join("out/seed.txt"), b"stale").unwrap();

        let mut graph = BuildActionGraph::new();
        let produce = write_action(&mut graph, "produce", "out/seed.txt", "fresh");
        let copy = graph.add_action(
            "copy-seed",
            BuildActionPayload::Copy {
                source: "out/seed.txt".to_string(),
            },
        );
        graph
            .action_mut(copy)
            .unwrap()
            .inputs
            .push(BuildActionInput {
                path: "out/seed.txt".to_string(),
                produced_by: Some(produce),
            });
        graph
            .action_mut(copy)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/copied.txt".to_string(),
                role: OutputRole::Object,
            });

        let published = root.path().join("published");
        materialize(&graph, &["out"], &[], root.path(), &published).unwrap();

        assert_eq!(
            fs::read_to_string(published.join("out/copied.txt")).unwrap(),
            "fresh",
            "the copy used the stale workspace file instead of the produced one"
        );
    }

    /// A tool that exits successfully without writing what it declared is an
    /// error. Reporting success here would let a later step read a stale file
    /// and fail far from the cause.
    #[test]
    fn a_successful_tool_that_omits_its_output_fails() {
        let root = fixture("missing_output");
        let mut graph = BuildActionGraph::new();
        let id = graph.add_action(
            "quiet-tool",
            BuildActionPayload::SystemTool {
                tool: absolute_true(),
                args: Vec::new(),
                env: Vec::new(),
                capture_stdout: None,
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/promised.txt".to_string(),
                role: OutputRole::Object,
            });

        let published = root.path().join("published");
        let error = materialize(&graph, &["out"], &[], root.path(), &published)
            .expect_err("the missing output should fail the build");
        assert!(
            matches!(error, MaterializeError::DeclaredOutputMissing { .. }),
            "expected a missing-output error, got: {error}"
        );
    }

    #[test]
    fn an_invalid_graph_is_never_executed() {
        let root = fixture("invalid");
        let mut graph = BuildActionGraph::new();
        write_action(&mut graph, "a", "out/same.txt", "one");
        write_action(&mut graph, "b", "out/same.txt", "two");

        let published = root.path().join("published");
        let error = materialize(&graph, &["out"], &[], root.path(), &published)
            .expect_err("a duplicate output should stop the build");
        assert!(matches!(error, MaterializeError::Invalid(_)));
        assert!(
            !published.exists(),
            "nothing may be published for a graph that never ran"
        );
    }

    /// A second materialization of the same plan is refused while the first
    /// holds the lock, rather than the two writing over each other.
    #[test]
    fn a_held_lock_refuses_a_second_materialization() {
        let root = fixture("lock");
        let lock_root = root.path().join(".fol/locks");
        let first = MaterializeLock::acquire(&lock_root, "plan-identity")
            .expect("the first acquire should succeed");

        let second = MaterializeLock::acquire(&lock_root, "plan-identity");
        assert!(
            matches!(second, Err(MaterializeError::Locked { .. })),
            "the second acquire should have been refused"
        );

        // Releasing lets the next build in, including after a panic, because
        // the release is in `Drop`. A process another test thread spawns holds
        // a copy of the descriptor until its exec closes it, so the release is
        // awaited briefly rather than assumed to be instant.
        drop(first);
        let mut reacquired = MaterializeLock::acquire(&lock_root, "plan-identity");
        for _ in 0..200 {
            if reacquired.is_ok() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
            reacquired = MaterializeLock::acquire(&lock_root, "plan-identity");
        }
        if let Err(error) = reacquired {
            panic!("the lock should be free once its holder is dropped: {error}");
        }
    }

    /// A lock file left behind by a build that was killed does not block the
    /// next one: what blocks is a held kernel lock, and a dead process holds
    /// none.
    #[test]
    fn a_lock_file_left_by_a_killed_build_does_not_block_the_next() {
        let root = fixture("stale_lock");
        let lock_root = root.path().join(".fol/locks");
        fs::create_dir_all(&lock_root).unwrap();
        // What a SIGKILLed build leaves: the file with its pid, no holder.
        fs::write(lock_root.join("plan-identity.lock"), "999999999\n").unwrap();

        let lock = MaterializeLock::acquire(&lock_root, "plan-identity")
            .expect("a stale lock file must not block a new materialization");
        assert!(
            matches!(
                MaterializeLock::acquire(&lock_root, "plan-identity"),
                Err(MaterializeError::Locked { .. })
            ),
            "the new holder's lock must still refuse a second build"
        );
        drop(lock);
    }

    /// Two different plans may materialize at once.
    #[test]
    fn different_plans_do_not_block_each_other() {
        let root = fixture("parallel_locks");
        let lock_root = root.path().join(".fol/locks");
        let _first = MaterializeLock::acquire(&lock_root, "plan-a").unwrap();
        assert!(MaterializeLock::acquire(&lock_root, "plan-b").is_ok());
    }

    /// A failed publication leaves the previous tree in place rather than
    /// nothing.
    #[test]
    fn a_previous_published_tree_survives_a_rerun() {
        let root = fixture("republish");
        let published = root.path().join("published");

        let mut first = BuildActionGraph::new();
        write_action(&mut first, "gen", "out/file.txt", "first");
        materialize(&first, &["out"], &[], root.path(), &published).unwrap();
        assert_eq!(
            fs::read_to_string(published.join("out/file.txt")).unwrap(),
            "first"
        );

        let mut second = BuildActionGraph::new();
        write_action(&mut second, "gen", "out/file.txt", "second");
        materialize(&second, &["out"], &[], root.path(), &published).unwrap();
        assert_eq!(
            fs::read_to_string(published.join("out/file.txt")).unwrap(),
            "second"
        );
        assert!(
            !super::previous_tree_path(&published).exists(),
            "the superseded tree should be cleaned up after a successful publish"
        );
    }

    /// Two clean materializations of one graph produce identical output
    /// hashes.
    #[test]
    fn two_clean_materializations_agree_on_every_output_hash() {
        let build = |label: &str| {
            let root = fixture(label);
            let mut graph = BuildActionGraph::new();
            write_action(&mut graph, "a", "out/a.txt", "alpha");
            write_action(&mut graph, "b", "out/b.txt", "beta");
            let published = root.path().join("published");
            let report = materialize(&graph, &["out"], &[], root.path(), &published).unwrap();
            // The fixture is dropped at the end of the closure; the hashes are
            // what is compared, not the tree.
            report.outputs
        };
        assert_eq!(build("repro_one"), build("repro_two"));
    }

    /// The trust policy is enforced at the point of execution, so no code path
    /// can reach an exec without passing it.
    #[test]
    fn a_tool_that_fails_the_trust_policy_never_runs() {
        let root = fixture("trust");
        let mut graph = BuildActionGraph::new();
        let id = graph.add_action(
            "bare-name-tool",
            BuildActionPayload::SystemTool {
                // A bare name would resolve through PATH at execution time.
                tool: "true".to_string(),
                args: Vec::new(),
                env: Vec::new(),
                capture_stdout: None,
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/result.txt".to_string(),
                role: OutputRole::Object,
            });

        let published = root.path().join("published");
        let error = materialize(&graph, &["out"], &[], root.path(), &published)
            .expect_err("the tool should be refused");
        assert!(
            matches!(error, MaterializeError::ToolRefused { .. }),
            "expected a trust refusal, got: {error}"
        );
        assert!(!published.exists(), "nothing may be published");
    }

    /// Only the requested closure runs.
    #[test]
    fn materializing_a_step_runs_only_its_closure() {
        let root = fixture("closure");
        let mut graph = BuildActionGraph::new();
        let base = write_action(&mut graph, "base", "out/base.txt", "base");
        let needed = write_action(&mut graph, "needed", "out/needed.txt", "needed");
        graph
            .action_mut(needed)
            .unwrap()
            .inputs
            .push(BuildActionInput {
                path: "out/base.txt".to_string(),
                produced_by: Some(base),
            });
        write_action(&mut graph, "unrelated", "out/unrelated.txt", "unrelated");

        let published = root.path().join("published");
        let report = materialize(&graph, &["out"], &[needed], root.path(), &published).unwrap();

        assert_eq!(
            report.executed,
            vec!["base".to_string(), "needed".to_string()]
        );
        assert!(!published.join("out/unrelated.txt").exists());
    }
}

#[cfg(test)]
mod escape_and_concurrency_tests {
    use super::tests_support::*;
    use super::*;
    use crate::action::BuildActionOutput;
    use crate::plan::OutputRole;

    /// A symlink inside the staging tree pointing outside it must not become a
    /// write target.
    ///
    /// The string check in `action_graph` cannot catch this: `out/link/file` is
    /// a well-formed relative path, and whether it escapes depends on what
    /// `out/link` points at on disk.
    #[test]
    #[cfg(unix)]
    fn a_symlink_out_of_the_staging_root_is_refused() {
        let root = fixture("symlink");
        let outside = root.path().join("outside");
        fs::create_dir_all(&outside).unwrap();

        // Pre-create the staging tree this plan will use, with a link that
        // aims out of it.
        let mut graph = BuildActionGraph::new();
        let id = graph.add_action(
            "gen",
            BuildActionPayload::Write {
                contents: "escaped".to_string(),
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/link/file.txt".to_string(),
                role: OutputRole::Object,
            });

        let order = graph.execution_order().unwrap();
        let identity = super::graph_identity(&graph, &order);
        let staging = root.path().join(".fol/staging").join(&identity);
        fs::create_dir_all(staging.join("out")).unwrap();
        std::os::unix::fs::symlink(&outside, staging.join("out/link")).unwrap();

        let published = root.path().join("published");
        let error = materialize(&graph, &["out"], &[], root.path(), &published);

        // Either the staging tree is cleared before use (so the link is gone
        // and the write is contained), or the escape is refused. Both are
        // correct; writing through the link is not.
        match error {
            Ok(_) => assert!(
                !outside.join("file.txt").exists(),
                "the build wrote through a symlink and escaped its root"
            ),
            Err(error) => assert!(
                error.to_string().contains("outside the staging root")
                    || error.to_string().contains("staging"),
                "unexpected failure: {error}"
            ),
        }
    }

    /// Two published roots that differ only in an extension must not share a
    /// rollback path.
    ///
    /// `Path::with_extension` replaces rather than appends, so `app.debug` and
    /// `app.release` both mapped to `app.previous`. Since `publish` removes
    /// that path, one build's publication could delete the tree another build
    /// was holding as its rollback copy.
    #[test]
    fn superseded_tree_paths_do_not_collide_between_published_roots() {
        let debug = super::previous_tree_path(Path::new("/out/app.debug"));
        let release = super::previous_tree_path(Path::new("/out/app.release"));
        assert_ne!(debug, release);
        assert_eq!(debug, Path::new("/out/app.debug.fol-previous"));

        // A root with no extension keeps working.
        assert_eq!(
            super::previous_tree_path(Path::new("/out/published")),
            Path::new("/out/published.fol-previous")
        );
    }

    /// Independent plans materialize concurrently; two builds of the same plan
    /// do not both proceed.
    #[test]
    fn independent_plans_materialize_in_parallel_and_colliding_ones_do_not() {
        let root = fixture("parallel");
        let workspace = root.path().to_path_buf();
        fs::create_dir_all(&workspace).unwrap();

        let handles: Vec<_> = (0..4)
            .map(|index| {
                let workspace = workspace.clone();
                std::thread::spawn(move || {
                    let mut graph = BuildActionGraph::new();
                    let id = graph.add_action(
                        format!("gen-{index}"),
                        BuildActionPayload::Write {
                            contents: format!("contents {index}"),
                        },
                    );
                    graph
                        .action_mut(id)
                        .unwrap()
                        .outputs
                        .push(BuildActionOutput {
                            path: format!("out/file-{index}.txt"),
                            role: OutputRole::Object,
                        });
                    let published = workspace.join(format!("published-{index}"));
                    materialize(&graph, &["out"], &[], &workspace, &published)
                        .map(|report| report.outputs.len())
                })
            })
            .collect();

        for handle in handles {
            let result = handle.join().expect("no materialization should panic");
            assert_eq!(
                result.expect("independent plans must not block each other"),
                1
            );
        }

        // Each published its own tree, and none deleted another's.
        for index in 0..4 {
            let path = workspace
                .join(format!("published-{index}"))
                .join(format!("out/file-{index}.txt"));
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                format!("contents {index}"),
                "plan {index} lost its output to a parallel build"
            );
        }
    }

    /// A run that fails partway publishes nothing, so the previous tree is
    /// still the one on disk.
    #[test]
    fn a_failed_run_leaves_the_previous_tree_intact() {
        let root = fixture("interrupted");
        let published = root.path().join("published");

        let mut good = BuildActionGraph::new();
        let first = good.add_action(
            "gen",
            BuildActionPayload::Write {
                contents: "committed".to_string(),
            },
        );
        good.action_mut(first)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/file.txt".to_string(),
                role: OutputRole::Object,
            });
        materialize(&good, &["out"], &[], root.path(), &published).unwrap();

        // A graph whose second action cannot complete: the tool succeeds and
        // does not produce what it declared.
        let mut broken = BuildActionGraph::new();
        let write = broken.add_action(
            "gen",
            BuildActionPayload::Write {
                contents: "replacement".to_string(),
            },
        );
        broken
            .action_mut(write)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/file.txt".to_string(),
                role: OutputRole::Object,
            });
        let quiet = broken.add_action(
            "quiet",
            BuildActionPayload::SystemTool {
                tool: absolute_true(),
                args: Vec::new(),
                env: Vec::new(),
                capture_stdout: None,
            },
        );
        broken
            .action_mut(quiet)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/never.txt".to_string(),
                role: OutputRole::Object,
            });

        materialize(&broken, &["out"], &[], root.path(), &published)
            .expect_err("the incomplete run should fail");

        assert_eq!(
            fs::read_to_string(published.join("out/file.txt")).unwrap(),
            "committed",
            "a failed run replaced the published tree with a partial one"
        );
        assert!(
            !published.join("out/never.txt").exists(),
            "a partial output reached the published tree"
        );
    }

    /// A `Compile` action reaches its executor, in graph order, and a failure
    /// there fails the build.
    ///
    /// Before M3 these payloads were declared and ordered but never executed:
    /// compilation happened beside the graph, which is the backend-only side
    /// channel M2 narrowed and M3 closes.
    #[test]
    fn compile_codegen_and_run_reach_their_executor_in_order() {
        #[derive(Default)]
        struct Recorder {
            calls: Vec<String>,
        }

        impl ActionExecutor for Recorder {
            fn compile(&mut self, artifact: &str, _staging: &Path) -> Result<(), String> {
                self.calls.push(format!("compile:{artifact}"));
                Ok(())
            }
            fn codegen(
                &mut self,
                generator: &str,
                _args: &[String],
                _staging: &Path,
            ) -> Result<(), String> {
                self.calls.push(format!("codegen:{generator}"));
                Ok(())
            }
            fn run(
                &mut self,
                artifact: &str,
                _args: &[String],
                _staging: &Path,
            ) -> Result<(), String> {
                self.calls.push(format!("run:{artifact}"));
                Ok(())
            }
        }

        let root = fixture("delegated");
        let mut graph = BuildActionGraph::new();
        let generate = graph.add_action(
            "gen",
            BuildActionPayload::Codegen {
                generator: "maker".to_string(),
                args: Vec::new(),
            },
        );
        let compile = graph.add_action(
            "compile",
            BuildActionPayload::Compile {
                artifact: "app".to_string(),
            },
        );
        graph.action_mut(compile).unwrap().depends_on.push(generate);
        let run = graph.add_action(
            "run",
            BuildActionPayload::Run {
                artifact: "app".to_string(),
                args: Vec::new(),
            },
        );
        graph.action_mut(run).unwrap().depends_on.push(compile);

        let mut recorder = Recorder::default();
        let published = root.path().join("published");
        materialize_with(&graph, &[], &[], root.path(), &published, &mut recorder)
            .expect("the delegated graph should materialize");

        assert_eq!(
            recorder.calls,
            vec![
                "codegen:maker".to_string(),
                "compile:app".to_string(),
                "run:app".to_string()
            ],
            "delegated actions must run in graph order"
        );
    }

    /// A failing compile fails the build rather than being swallowed.
    #[test]
    fn a_failing_delegated_action_fails_the_build() {
        struct Failing;
        impl ActionExecutor for Failing {
            fn compile(&mut self, _artifact: &str, _staging: &Path) -> Result<(), String> {
                Err("the compiler said no".to_string())
            }
            fn codegen(
                &mut self,
                _generator: &str,
                _args: &[String],
                _staging: &Path,
            ) -> Result<(), String> {
                Ok(())
            }
            fn run(
                &mut self,
                _artifact: &str,
                _args: &[String],
                _staging: &Path,
            ) -> Result<(), String> {
                Ok(())
            }
        }

        let root = fixture("delegated_failure");
        let mut graph = BuildActionGraph::new();
        graph.add_action(
            "compile",
            BuildActionPayload::Compile {
                artifact: "app".to_string(),
            },
        );

        let published = root.path().join("published");
        let error = materialize_with(&graph, &[], &[], root.path(), &published, &mut Failing)
            .expect_err("a failing compile should fail the build");
        assert!(
            matches!(error, MaterializeError::DelegatedActionFailed { .. }),
            "expected a delegated failure, got: {error}"
        );
        assert!(error.to_string().contains("the compiler said no"));
        assert!(!published.exists(), "nothing may be published");
    }

    #[test]
    #[cfg(unix)]
    fn copy_source_escaping_workspace_through_symlink_is_refused() {
        let root = fixture("copy_symlink_escape");
        fs::create_dir_all(root.path()).unwrap();
        let outside = root.path().join("outside.txt");
        fs::write(&outside, b"secret").unwrap();
        let workspace = root.path().join("ws");
        fs::create_dir_all(workspace.join("src")).unwrap();
        std::os::unix::fs::symlink(&outside, workspace.join("src/link.txt")).unwrap();

        let mut graph = BuildActionGraph::new();
        graph.declare_source("src/link.txt");
        let copy = graph.add_action(
            "copy-link",
            BuildActionPayload::Copy {
                source: "src/link.txt".to_string(),
            },
        );
        graph
            .action_mut(copy)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/copied.txt".to_string(),
                role: OutputRole::Object,
            });

        let published = workspace.join("published");
        let error = materialize(&graph, &["out"], &[], &workspace, &published)
            .expect_err("escaping symlink copy source should fail");
        assert!(error.to_string().contains("outside"));
    }

    #[test]
    #[cfg(unix)]
    fn publishing_over_a_dangling_symlink_succeeds() {
        let root = fixture("dangling_publish");
        fs::create_dir_all(root.path()).unwrap();
        let published = root.path().join("published");
        std::os::unix::fs::symlink(root.path().join("does-not-exist"), &published).unwrap();

        let mut graph = BuildActionGraph::new();
        let id = graph.add_action(
            "gen",
            BuildActionPayload::Write {
                contents: "fresh".to_string(),
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/file.txt".to_string(),
                role: OutputRole::Object,
            });

        materialize(&graph, &["out"], &[], root.path(), &published)
            .expect("dangling published symlink should be replaced cleanly");
        assert_eq!(
            fs::read_to_string(published.join("out/file.txt")).unwrap(),
            "fresh"
        );
    }

    #[test]
    fn distinct_plans_targeting_same_published_root_lock_each_other() {
        let root = fixture("same_publish_lock");
        let workspace = root.path().to_path_buf();
        let published = workspace.join("shared-published");
        let lock_key = super::published_root_lock_key(&published).unwrap();
        let _held = MaterializeLock::acquire(&workspace.join(".fol/locks"), &lock_key).unwrap();

        let mut graph = BuildActionGraph::new();
        let id = graph.add_action(
            "gen",
            BuildActionPayload::Write {
                contents: "second".to_string(),
            },
        );
        graph
            .action_mut(id)
            .unwrap()
            .outputs
            .push(BuildActionOutput {
                path: "out/file.txt".to_string(),
                role: OutputRole::Object,
            });

        let error = materialize(&graph, &["out"], &[], &workspace, &published)
            .expect_err("second materialization sharing published_root must be locked out");
        assert!(matches!(error, MaterializeError::Locked { .. }));
    }
}

#[cfg(test)]
mod tool_identity_tests {
    use crate::action::{BuildAction, BuildActionPayload};

    fn tool_action(tool: &str) -> BuildAction {
        BuildAction {
            id: crate::action::BuildActionId(0),
            name: "probe".to_string(),
            payload: BuildActionPayload::SystemTool {
                tool: tool.to_string(),
                args: Vec::new(),
                env: Vec::new(),
                capture_stdout: None,
            },
            inputs: Vec::new(),
            outputs: Vec::new(),
            depends_on: Vec::new(),
            target: None,
        }
    }

    /// Replacing a tool at the same path changes what the plan will produce.
    ///
    /// The path is unchanged, so an identity taken over paths alone is
    /// unchanged too -- and the cache hands back results the new tool never
    /// produced. This is the whole reason the digest is folded in.
    #[test]
    fn a_replaced_tool_at_one_path_changes_the_identity() {
        let fixture = fol_testkit::TempFixture::new("fol-tool-identity");
        std::fs::create_dir_all(fixture.path()).expect("fixture root");
        let tool = fixture.path().join("probe-tool");
        std::fs::write(&tool, b"#!/bin/sh\nexit 0\n").expect("tool writable");

        let path = tool.to_string_lossy().into_owned();
        let action = tool_action(&path);
        let digests_of = |action: &BuildAction| {
            let mut digests = std::collections::BTreeMap::new();
            if let Some(content) = crate::action_trust::fingerprint_tool(&tool, &[]).content_digest
            {
                digests.insert(path.clone(), content);
            }
            action.cache_identity_with_tools(&digests)
        };

        let before = digests_of(&action);
        std::fs::write(&tool, b"#!/bin/sh\nexit 1\n").expect("tool rewritable");
        let after = digests_of(&action);

        assert_ne!(
            before, after,
            "a different tool at the same path must not reuse the cache"
        );
        // The plan itself is untouched, which is exactly the trap.
        assert_eq!(
            action.cache_identity(),
            tool_action(&path).cache_identity(),
            "the plan-only identity is what missed this"
        );
    }

    /// A tool that is not there contributes nothing rather than a placeholder.
    #[test]
    fn an_unreadable_tool_contributes_no_identity() {
        let action = tool_action("/nonexistent/probe-tool");
        let empty = std::collections::BTreeMap::new();
        assert_eq!(
            action.cache_identity_with_tools(&empty),
            action.cache_identity(),
            "an absent tool should not invent an identity"
        );
    }

    #[cfg(unix)]
    #[test]
    fn published_root_lock_key_does_not_dereference_live_leaf_symlink() {
        let fixture = fol_testkit::TempFixture::new("fol-publish-lock-key");
        let target = fixture.path().join("target_dir");
        let published = fixture.path().join("out");
        std::fs::create_dir_all(&target).expect("target dir");
        std::os::unix::fs::symlink(&target, &published).expect("leaf symlink");

        let before = super::published_root_lock_key(&published).expect("lock key for symlink");
        std::fs::remove_file(&published).expect("remove symlink");
        std::fs::create_dir_all(&published).expect("create real dir");
        let after = super::published_root_lock_key(&published).expect("lock key for real dir");

        assert_eq!(before, after);
    }
}
