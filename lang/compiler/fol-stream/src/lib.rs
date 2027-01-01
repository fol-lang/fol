// FOL Stream - Sophisticated file/folder to character stream conversion
// Handles .mod directories specially and creates unified character streams

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Virtual source overrides mapping file paths to in-memory contents.
pub type SourceOverlay = HashMap<PathBuf, Arc<str>>;

thread_local! {
    static ACTIVE_OVERLAY: RefCell<Option<SourceOverlay>> = const { RefCell::new(None) };
}

/// Runs `f` with `overlay` installed as the thread-local source overlay.
pub fn with_source_overlay<T>(overlay: &SourceOverlay, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<SourceOverlay>);
    impl Drop for Restore {
        fn drop(&mut self) {
            ACTIVE_OVERLAY.with(|slot| *slot.borrow_mut() = self.0.take());
        }
    }
    let previous = ACTIVE_OVERLAY.with(|slot| slot.borrow_mut().replace(overlay.clone()));
    let _restore = Restore(previous);
    f()
}

/// Reads a source file from the active thread-local overlay if present, else from disk.
pub fn read_source_text(path: &Path) -> std::io::Result<String> {
    if let Some(text) = overlay_lookup(path) {
        return Ok(text.to_string());
    }
    std::fs::read_to_string(path)
}

fn read_error(path: &str, error: &std::io::Error) -> StreamError {
    if error.kind() == std::io::ErrorKind::InvalidData {
        if let Some((line, column)) = std::fs::read(path)
            .ok()
            .and_then(|bytes| invalid_text_place(&bytes))
        {
            return StreamError::InvalidText {
                path: path.to_string(),
                line,
                column,
            };
        }
    }
    StreamError::ReadFailed(format!("Failed to read file {path}: {error}"))
}

/// The line and the column of the first byte that is not UTF-8.
fn invalid_text_place(bytes: &[u8]) -> Option<(usize, usize)> {
    let error = std::str::from_utf8(bytes).err()?;
    let valid = std::str::from_utf8(&bytes[..error.valid_up_to()]).ok()?;
    let last_line = valid.rsplit('\n').next().unwrap_or_default();
    Some((
        valid.matches('\n').count() + 1,
        last_line.chars().count() + 1,
    ))
}

/// The characters of a source without a byte order mark in front.
/// Characters that a stream passes over, and where it goes on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gap {
    pub start: usize,
    pub end: usize,
    pub row: usize,
    pub col: usize,
}

/// Reads the text of every source.
pub fn load_sources(mut sources: Vec<Source>) -> Result<Vec<Source>, StreamError> {
    for source in &mut sources {
        source.data = read_source_text(Path::new(&source.path))
            .map_err(|error| read_error(&source.path, &error))?;
    }
    Ok(sources)
}

fn overlay_lookup(path: &Path) -> Option<Arc<str>> {
    ACTIVE_OVERLAY.with(|slot| {
        let borrow = slot.borrow();
        let map = borrow.as_ref()?;
        if let Some(text) = map.get(path) {
            return Some(Arc::clone(text));
        }
        if let Ok(canon) = std::fs::canonicalize(path) {
            if let Some(text) = map.get(&canon) {
                return Some(Arc::clone(text));
            }
        }
        None
    })
}

fn overlay_fol_files_under(directory: &Path) -> Vec<String> {
    let dir_canon = std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
    ACTIVE_OVERLAY.with(|slot| {
        let borrow = slot.borrow();
        let Some(map) = borrow.as_ref() else {
            return Vec::new();
        };
        let mut extra = Vec::new();
        for key in map.keys() {
            if key.extension().and_then(OsStr::to_str) != Some("fol") {
                continue;
            }
            let Ok(rel) = key.strip_prefix(&dir_canon) else {
                continue;
            };
            if rel.components().any(|comp| {
                let s = comp.as_os_str().to_string_lossy();
                s.ends_with(".mod")
                    || matches!(
                        s.as_ref(),
                        ".fol" | ".git" | ".direnv" | "target" | "result" | "node_modules"
                    )
            }) {
                continue;
            }
            extra.push(key.to_string_lossy().to_string());
        }
        extra
    })
}

/// Stream-local error type for file I/O failures.
#[derive(Debug, Clone)]
pub enum StreamError {
    NoSources,
    /// A directory without '.fol' files.
    NoSourceFiles,
    ReadFailed(String),
    /// A file with bytes that are not UTF-8, and the place of the first one.
    InvalidText {
        path: String,
        line: usize,
        column: usize,
    },
    InvalidPath(String),
    InvalidNamespace(String),
}

impl std::fmt::Display for StreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StreamError::NoSources => write!(f, "No sources provided"),
            StreamError::NoSourceFiles => write!(f, "No .fol files found"),
            StreamError::ReadFailed(msg) => write!(f, "{msg}"),
            StreamError::InvalidText { path, .. } => {
                write!(f, "The file {path} is not valid UTF-8 text")
            }
            StreamError::InvalidPath(msg) => write!(f, "{msg}"),
            StreamError::InvalidNamespace(msg) => write!(f, "{msg}"),
        }
    }
}

impl std::error::Error for StreamError {}

/// Character provider trait for streaming characters with location info
pub trait CharacterProvider {
    fn next_char(&mut self) -> Option<(char, Location)>;
}

/// Location tracking for characters in source files
#[derive(Debug, Clone)]
pub struct Location {
    pub row: usize,
    pub col: usize,
    pub file: Option<std::sync::Arc<str>>,
}

/// Source file representation with namespace information
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Default)]
pub struct Source {
    pub call: String,      // Original call path
    pub path: String,      // Absolute file path
    pub data: String,      // File contents
    pub namespace: String, // Namespace path (e.g., "math::vector")
    pub package: String,   // Package name (root namespace)
}

/// Source type for path validation
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum SourceType {
    File,
    Folder,
}

impl Source {
    /// The characters of the loaded text without a byte order mark.
    pub fn characters(&self) -> Box<[char]> {
        let text = self.data.as_str();
        text.strip_prefix('\u{feff}')
            .unwrap_or(text)
            .chars()
            .collect()
    }

    /// Initialize sources from input path with package name
    pub fn init(input: &str, source_type: SourceType) -> Result<Vec<Self>, StreamError> {
        let package_name = detect_package_name(input)?;
        source(input, source_type, &package_name)
    }

    /// Initialize sources with explicit package name
    pub fn init_with_package(
        input: &str,
        source_type: SourceType,
        package_name: &str,
    ) -> Result<Vec<Self>, StreamError> {
        let package_name = validate_package_name(package_name)?;
        source(input, source_type, &package_name)
    }

    /// Get the full or relative path
    pub fn path(&self, abs: bool) -> String {
        if abs {
            self.path.clone()
        } else {
            self.rel_path()
        }
    }

    /// Stream-boundary identity excludes the original call site and keeps the
    /// canonical file plus the logical package/namespace chosen for this run.
    pub fn identity(&self) -> (String, String, String) {
        (
            self.path.clone(),
            self.package.clone(),
            self.namespace.clone(),
        )
    }

    fn rel_path(&self) -> String {
        std::fs::canonicalize(&self.path)
            .unwrap_or_else(|_| self.path.clone().into())
            .as_path()
            .to_str()
            .unwrap_or(&self.path)
            .trim_start_matches(&self.abs_path())
            .to_string()
    }

    fn abs_path(&self) -> String {
        std::fs::canonicalize(&self.call)
            .unwrap_or_else(|_| self.call.clone().into())
            .as_path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_str()
            .unwrap_or(".")
            .to_string()
    }

    pub fn module(&self) -> String {
        std::fs::canonicalize(&self.path)
            .unwrap_or_else(|_| self.path.clone().into())
            .as_path()
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_str()
            .unwrap_or(".")
            .trim_start_matches(&self.abs_path())
            .to_string()
    }
}

/// Multi-source file stream for handling complex folder structures
pub struct FileStream {
    sources: Vec<Source>,
    char_buffers: Vec<Box<[char]>>,
    gaps: VecDeque<Gap>,
    current_source: usize,
    position: usize,
    location: Location,
}

impl Default for FileStream {
    fn default() -> Self {
        Self {
            sources: Vec::new(),
            char_buffers: Vec::new(),
            gaps: VecDeque::new(),
            current_source: 0,
            position: 0,
            location: Location {
                row: 1,
                col: 1,
                file: None,
            },
        }
    }
}

impl FileStream {
    /// Create from a single file path
    pub fn from_file(path: &str) -> Result<Self, StreamError> {
        let sources = Source::init(path, SourceType::File)?;
        Self::from_sources(sources)
    }

    /// Create from a folder path (with sophisticated .mod handling)
    pub fn from_folder(path: &str) -> Result<Self, StreamError> {
        let sources = Source::init(path, SourceType::Folder)?;
        Self::from_sources(sources)
    }

    /// Create from a list of sources
    pub fn from_sources(sources: Vec<Source>) -> Result<Self, StreamError> {
        if sources.is_empty() {
            return Err(StreamError::NoSources);
        }

        // Eager loading is intentional for this hardening cycle so stream identity,
        // traversal order, and per-file location resets are fixed before later phases.
        Self::from_preloaded(load_sources(sources)?)
    }

    /// Create from pre-loaded sources without reading from disk.
    ///
    /// Each source must have its `data` field already populated. The `path`
    /// field is used for location reporting but the file is never read.
    pub fn from_preloaded(sources: Vec<Source>) -> Result<Self, StreamError> {
        if sources.is_empty() {
            return Err(StreamError::NoSources);
        }
        let char_buffers = sources.iter().map(Source::characters).collect::<Vec<_>>();
        let first_file: std::sync::Arc<str> = sources[0].path.as_str().into();
        Ok(Self {
            sources,
            char_buffers,
            gaps: VecDeque::new(),
            current_source: 0,
            position: 0,
            location: Location {
                row: 1,
                col: 1,
                file: Some(first_file),
            },
        })
    }

    /// Creates a stream of one loaded source that leaves `gaps` out, which are
    /// in order and count the characters of `Source::characters`.
    pub fn with_gaps(source: Source, characters: Box<[char]>, gaps: Vec<Gap>) -> Self {
        let file = source.path.as_str().into();
        Self {
            sources: vec![source],
            char_buffers: vec![characters],
            gaps: gaps.into(),
            current_source: 0,
            position: 0,
            location: Location {
                row: 1,
                col: 1,
                file: Some(file),
            },
        }
    }

    /// Get current source being processed
    pub fn current_source(&self) -> Option<&Source> {
        self.sources.get(self.current_source)
    }

    /// Get all sources
    pub fn sources(&self) -> &[Source] {
        &self.sources
    }
}

impl CharacterProvider for FileStream {
    fn next_char(&mut self) -> Option<(char, Location)> {
        // Check if we need to move to next source
        while self.current_source < self.sources.len() {
            if self.position >= self.char_buffers[self.current_source].len() {
                // Move to next source
                self.current_source += 1;
                self.position = 0;

                if self.current_source < self.sources.len() {
                    // Update location for new file
                    self.location = Location {
                        row: 1,
                        col: 1,
                        file: Some(self.sources[self.current_source].path.as_str().into()),
                    };
                }
                continue;
            }

            // Get character from current position
            if let Some(gap) = self.gaps.front().filter(|gap| gap.start == self.position) {
                self.position = gap.end;
                self.location.row = gap.row;
                self.location.col = gap.col;
                self.gaps.pop_front();
                continue;
            }
            let ch = self.char_buffers[self.current_source][self.position];
            let loc = self.location.clone();

            self.position += 1;
            if ch == '\n' {
                self.location.row += 1;
                self.location.col = 1;
            } else {
                self.location.col += 1;
            }

            return Some((ch, loc));
        }

        None
    }
}

/// Create sources from input path and type with namespace support
fn source(
    input: &str,
    source_type: SourceType,
    package_name: &str,
) -> Result<Vec<Source>, StreamError> {
    let mut sources = Vec::new();
    let validated_path = check_validity(input, source_type.clone())?;

    match source_type {
        SourceType::File => {
            let namespace = compute_namespace(&validated_path, &validated_path, package_name)?;
            sources.push(Source {
                call: input.to_string(),
                path: validated_path,
                data: String::new(), // Will be loaded later
                namespace,
                package: package_name.to_string(),
            });
        }
        SourceType::Folder => {
            let mut discovered_files = from_dir(&validated_path)?;
            let extra_overlay_files = overlay_fol_files_under(Path::new(&validated_path));
            if !extra_overlay_files.is_empty() {
                for extra in extra_overlay_files {
                    if !discovered_files.contains(&extra) {
                        discovered_files.push(extra);
                    }
                }
                discovered_files.sort();
            }
            if discovered_files.is_empty() {
                return Err(StreamError::NoSourceFiles);
            }

            for file_path in discovered_files {
                let namespace = compute_namespace(&file_path, &validated_path, package_name)?;
                sources.push(Source {
                    call: input.to_string(),
                    path: file_path,
                    data: String::new(), // Will be loaded later
                    namespace,
                    package: package_name.to_string(),
                });
            }
        }
    }

    Ok(sources)
}

/// Whether a folder of this name holds no sources of its package.
pub fn is_ignored_dir_name(filename: &str) -> bool {
    filename.ends_with(".mod")
        || matches!(
            filename,
            ".fol" | ".git" | ".direnv" | "target" | "result" | "node_modules"
        )
}

#[cfg(unix)]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DirIdentity {
    dev: u64,
    ino: u64,
}

#[cfg(not(unix))]
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct DirIdentity {
    path: PathBuf,
}

fn dir_identity(path: &Path) -> Result<DirIdentity, StreamError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let meta = std::fs::metadata(path).map_err(|e| {
            StreamError::ReadFailed(format!("Cannot stat directory {}: {}", path.display(), e))
        })?;
        Ok(DirIdentity {
            dev: meta.dev(),
            ino: meta.ino(),
        })
    }
    #[cfg(not(unix))]
    {
        let canonical = std::fs::canonicalize(path).map_err(|e| {
            StreamError::ReadFailed(format!(
                "Cannot resolve directory {}: {}",
                path.display(),
                e
            ))
        })?;
        Ok(DirIdentity { path: canonical })
    }
}

fn from_dir(directory: &str) -> Result<Vec<String>, StreamError> {
    let root_path = Path::new(directory);
    let canonical_root = std::fs::canonicalize(root_path).map_err(|e| {
        StreamError::ReadFailed(format!("Cannot resolve directory {}: {}", directory, e))
    })?;
    let mut visited = std::collections::HashSet::new();
    visited.insert(dir_identity(&canonical_root)?);
    let mut files = Vec::new();
    walk_dir(root_path, &canonical_root, &mut visited, &mut files)?;
    Ok(files)
}

fn walk_dir(
    directory: &Path,
    canonical_root: &Path,
    visited: &mut std::collections::HashSet<DirIdentity>,
    files: &mut Vec<String>,
) -> Result<(), StreamError> {
    let paths = std::fs::read_dir(directory).map_err(|e| {
        StreamError::ReadFailed(format!(
            "Cannot read directory {}: {}",
            directory.display(),
            e
        ))
    })?;
    let mut entries = paths
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| StreamError::ReadFailed(format!("Cannot read directory entry: {}", e)))?;
    entries.sort_by(|left, right| {
        left.file_name()
            .to_string_lossy()
            .cmp(&right.file_name().to_string_lossy())
    });

    for entry in entries {
        let entry_path = entry.path();
        let filepath = entry_path.to_string_lossy().to_string();
        let filename = entry.file_name().to_string_lossy().to_string();
        let file_type = entry.file_type().map_err(|e| {
            StreamError::ReadFailed(format!(
                "Cannot inspect directory entry {}: {}",
                entry_path.display(),
                e
            ))
        })?;

        if file_type.is_symlink() {
            if is_ignored_dir_name(&filename) {
                continue;
            }
            let is_fol_entry = entry_path.extension().and_then(OsStr::to_str) == Some("fol");
            let canonical_target = match std::fs::canonicalize(&entry_path) {
                Ok(target) => target,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound && !is_fol_entry => {
                    continue;
                }
                Err(e) => {
                    return Err(StreamError::InvalidPath(format!(
                        "Cannot resolve symlink {}: {}",
                        entry_path.display(),
                        e
                    )));
                }
            };
            let is_dir_target = canonical_target.is_dir();
            let is_fol_target = is_fol_entry && canonical_target.is_file();
            if is_dir_target || is_fol_entry {
                if !canonical_target.starts_with(canonical_root) {
                    return Err(StreamError::InvalidPath(format!(
                        "Symlink {} escapes source root {}",
                        entry_path.display(),
                        canonical_root.display()
                    )));
                }
                if is_dir_target {
                    let identity = dir_identity(&canonical_target)?;
                    if !visited.insert(identity) {
                        return Err(StreamError::InvalidPath(format!(
                            "Symlink cycle detected at {}",
                            entry_path.display()
                        )));
                    }
                    walk_dir(&entry_path, canonical_root, visited, files)?;
                } else if is_fol_target {
                    files.push(filepath);
                } else {
                    return Err(StreamError::InvalidPath(format!(
                        "Symlink {} does not point to a regular file",
                        entry_path.display()
                    )));
                }
            }
            continue;
        }

        if file_type.is_dir() {
            if is_ignored_dir_name(&filename) {
                continue;
            }
            let identity = dir_identity(&entry_path)?;
            if !visited.insert(identity) {
                return Err(StreamError::InvalidPath(format!(
                    "Directory cycle detected at {}",
                    entry_path.display()
                )));
            }
            walk_dir(&entry_path, canonical_root, visited, files)?;
        } else if file_type.is_file()
            && entry_path.extension().and_then(OsStr::to_str) == Some("fol")
        {
            files.push(filepath);
        }
    }

    Ok(())
}

/// Validate input path and return canonical path
fn check_validity(input: &str, source_type: SourceType) -> Result<String, StreamError> {
    let path = Path::new(input);

    if !path.exists() {
        if source_type == SourceType::File && overlay_lookup(path).is_some() {
            return Ok(path.to_string_lossy().to_string());
        }
        return Err(StreamError::InvalidPath(format!(
            "Path {} does not exist",
            input
        )));
    }

    let canonical_path = std::fs::canonicalize(path)
        .map_err(|e| StreamError::InvalidPath(format!("Cannot resolve path {}: {}", input, e)))?
        .to_string_lossy()
        .to_string();

    match (path.is_dir(), source_type) {
        (true, SourceType::Folder) => Ok(canonical_path),
        (false, SourceType::File) => Ok(canonical_path),
        (false, SourceType::Folder) => {
            // If file provided but folder expected, use parent directory
            if let Some(parent) = path.parent() {
                let parent_canonical = std::fs::canonicalize(parent)
                    .map_err(|e| {
                        StreamError::InvalidPath(format!("Cannot resolve parent path: {}", e))
                    })?
                    .to_string_lossy()
                    .to_string();
                Ok(parent_canonical)
            } else {
                Err(StreamError::InvalidPath(format!(
                    "Invalid path for folder source: {}",
                    input
                )))
            }
        }
        (true, SourceType::File) => Err(StreamError::InvalidPath(format!(
            "Expected file but got directory: {}",
            input
        ))),
    }
}

/// Create iterator over sources from input path
pub fn sources(
    input: String,
    source_type: SourceType,
) -> Result<impl Iterator<Item = Source>, StreamError> {
    let sources = Source::init(&input, source_type)?;
    Ok(sources.into_iter())
}

/// Derive a package identifier from an arbitrary file-system name.
///
/// Directory names are not identifiers: `my-proj`, `2024-notes` and `a b` are
/// all ordinary folder names that no filesystem objects to. Every character a
/// namespace component cannot carry becomes `_`, runs collapse (a component may
/// not contain `__`), and a leading digit gets an `_` prefix. `None` means the
/// name held nothing usable at all, leaving the fallback to the caller.
pub fn sanitize_package_name(raw: &str) -> Option<String> {
    let mut name = String::with_capacity(raw.len() + 1);
    for ch in raw.chars() {
        let mapped = if ch.is_ascii_alphanumeric() || ch == '_' {
            ch
        } else {
            '_'
        };
        if mapped == '_' && name.ends_with('_') {
            continue;
        }
        name.push(mapped);
    }

    if name.starts_with(|ch: char| ch.is_ascii_digit()) {
        name.insert(0, '_');
    }

    (!name.is_empty()).then_some(name)
}

/// Detect package name from the explicit entry root instead of host build files.
///
/// The path is absolutized first so every spelling of one file -- `main.fol`,
/// `./main.fol`, `pkg/main.fol`, `/abs/pkg/main.fol` -- derives the same
/// package instead of the bare relative form silently falling through to the
/// file stem.
fn detect_package_name(input_path: &str) -> Result<String, StreamError> {
    let path = absolute_input_path(std::path::Path::new(input_path));
    let root = if path.is_file() {
        path.parent().unwrap_or(path.as_path())
    } else {
        path.as_path()
    };
    let derived = root
        .file_name()
        .and_then(|name| name.to_str())
        .filter(|name| !name.is_empty())
        .map(str::to_string)
        .or_else(|| {
            path.file_stem()
                .and_then(|name| name.to_str())
                .filter(|name| !name.is_empty())
                .map(str::to_string)
        })
        .and_then(|name| sanitize_package_name(&name))
        .unwrap_or_else(|| "root".to_string());

    validate_package_name(&derived)
}

fn absolute_input_path(path: &std::path::Path) -> std::path::PathBuf {
    if let Ok(canonical) = std::fs::canonicalize(path) {
        return canonical;
    }

    let joined = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };

    let mut normalized = std::path::PathBuf::new();
    for component in joined.components() {
        match component {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if !normalized.pop() {
                    normalized.push(component.as_os_str());
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn validate_package_name(package_name: &str) -> Result<String, StreamError> {
    if is_valid_namespace_component(package_name) {
        Ok(package_name.to_string())
    } else {
        Err(StreamError::InvalidNamespace(format!(
            "Invalid package name '{}': package names must follow namespace identifier rules",
            package_name
        )))
    }
}

/// Compute namespace from file path relative to project root
fn compute_namespace(
    file_path: &str,
    root_path: &str,
    package_name: &str,
) -> Result<String, StreamError> {
    let file_path = std::path::Path::new(file_path);
    let root_path = std::path::Path::new(root_path);

    // Get the directory containing the file (not the file itself)
    let file_dir = file_path.parent().unwrap_or(root_path);

    // Compute relative path from root to file directory
    let relative_path = if file_dir == root_path {
        // File is in root directory
        None
    } else {
        // Try to get relative path
        file_dir.strip_prefix(root_path).ok()
    };

    match relative_path {
        None => {
            // File is in root directory -> root namespace (package name)
            Ok(package_name.to_string())
        }
        Some(rel_path) => {
            // File is in subdirectory -> build namespace path
            let mut namespace_parts = vec![package_name.to_string()];

            for component in rel_path.components() {
                let name = component.as_os_str().to_str().ok_or_else(|| {
                    StreamError::InvalidNamespace(
                        "Invalid namespace component: path segment is not valid UTF-8".to_string(),
                    )
                })?;

                // Skip .mod directories in namespace (they were already filtered out)
                if name.ends_with(".mod") {
                    continue;
                }

                if !is_valid_namespace_component(name) {
                    return Err(StreamError::InvalidNamespace(format!(
                        "Invalid namespace component '{}': namespace components must follow identifier rules",
                        name
                    )));
                }

                namespace_parts.push(name.to_string());
            }

            Ok(namespace_parts.join("::"))
        }
    }
}

/// Check if a name is a valid namespace component (no dots, valid identifier)
fn is_valid_namespace_component(name: &str) -> bool {
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };

    if !first.is_ascii() || first.is_ascii_digit() || !(first.is_ascii_alphabetic() || first == '_')
    {
        return false;
    }

    if name.contains("__") {
        return false;
    }

    chars.all(|ch| ch.is_ascii() && (ch.is_ascii_alphanumeric() || ch == '_'))
}

#[cfg(test)]
mod unit_tests {
    use super::*;
    use std::fs;

    #[test]
    fn from_sources_precomputes_char_buffers_for_every_source() {
        let temp_root = fol_testkit::TempFixture::new("fol_stream_char_buffers");
        fs::create_dir_all(temp_root.join("nested"))
            .expect("Should create temp folders for char-buffer test");
        fs::write(temp_root.join("alpha.fol"), "alpha\n").expect("Should write alpha temp source");
        fs::write(temp_root.join("nested/beta.fol"), "beta\u{1f30d}\n")
            .expect("Should write beta temp source");

        let sources = Source::init(
            temp_root
                .to_str()
                .expect("Temp root path should be valid UTF-8"),
            SourceType::Folder,
        )
        .expect("Should discover temp sources for char-buffer test");
        let mut stream =
            FileStream::from_sources(sources).expect("Should build stream with cached buffers");

        assert_eq!(
            stream.char_buffers.len(),
            stream.sources.len(),
            "FileStream should precompute one reusable character buffer per source"
        );
        for (source, buffer) in stream.sources.iter().zip(stream.char_buffers.iter()) {
            let buffered: String = buffer.iter().collect();
            assert_eq!(
                buffered, source.data,
                "Each cached character buffer should mirror the eagerly loaded source text"
            );
        }

        let expected_buffers = stream
            .char_buffers
            .iter()
            .map(|buffer| buffer.to_vec())
            .collect::<Vec<_>>();
        while let Some((_ch, _loc)) = stream.next_char() {}

        assert_eq!(
            stream
                .char_buffers
                .iter()
                .map(|buffer| buffer.to_vec())
                .collect::<Vec<_>>(),
            expected_buffers,
            "Streaming across file boundaries should reuse precomputed character buffers without rebuilding them"
        );

        fs::remove_dir_all(&temp_root).ok();
    }

    #[test]
    fn from_dir_skips_internal_fol_workspace_directory() {
        let temp_root = fol_testkit::TempFixture::new("fol_stream_skip_internal_fol");
        fs::create_dir_all(temp_root.join(".fol/cache"))
            .expect("Should create internal .fol directory");
        fs::write(
            temp_root.join("src.fol"),
            "fun[] main(): int = {\n    return 7;\n};\n",
        )
        .expect("Should write visible source file");
        fs::write(
            temp_root.join(".fol/cache/generated.fol"),
            "fun[] ghost(): int = {\n    return 0;\n};\n",
        )
        .expect("Should write hidden internal source file");

        let discovered = from_dir(
            temp_root
                .to_str()
                .expect("Temp root path should be valid UTF-8"),
        )
        .expect("Directory traversal should succeed");

        assert_eq!(discovered.len(), 1);
        assert!(
            discovered[0].ends_with("src.fol"),
            "Only visible package sources should be discovered: {:?}",
            discovered
        );

        fs::remove_dir_all(&temp_root).ok();
    }

    #[test]
    fn sanitized_package_names_are_always_valid_namespace_components() {
        for raw in [
            "my-proj",
            "2024-notes",
            "a--b",
            "sp ace",
            "dot.name",
            "kebab-",
            "-lead",
            "ünïcode",
            "_",
            "already_fine",
        ] {
            let sanitized =
                sanitize_package_name(raw).unwrap_or_else(|| panic!("'{raw}' should sanitize"));
            assert!(
                is_valid_namespace_component(&sanitized),
                "'{raw}' sanitized into '{sanitized}', which is still not a namespace component"
            );
        }

        assert_eq!(sanitize_package_name("my-proj").as_deref(), Some("my_proj"));
        assert_eq!(sanitize_package_name("a--b").as_deref(), Some("a_b"));
        assert_eq!(
            sanitize_package_name("2024-notes").as_deref(),
            Some("_2024_notes")
        );
        assert_eq!(
            sanitize_package_name("already_fine").as_deref(),
            Some("already_fine")
        );
        assert_eq!(sanitize_package_name(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_rejects_symlink_loops_and_root_escapes() {
        use std::os::unix::fs::symlink;

        let loop_root = fol_testkit::TempFixture::new("fol_stream_symlink_loop");
        fs::create_dir_all(&loop_root).expect("Should create loop_root");
        fs::write(
            loop_root.join("main.fol"),
            "fun[] main(): int = { return 1; };\n",
        )
        .expect("Should write main.fol");
        symlink(".", loop_root.join("loop")).expect("Should create symlink loop");

        let loop_err = from_dir(loop_root.to_str().expect("UTF-8 path"))
            .expect_err("Symlink loop must error instead of recursing");
        assert!(
            matches!(loop_err, StreamError::InvalidPath(_)),
            "Expected InvalidPath for symlink loop, got {:?}",
            loop_err
        );

        let escape_root = fol_testkit::TempFixture::new("fol_stream_symlink_escape");
        let outside_root = fol_testkit::TempFixture::new("fol_stream_symlink_outside");
        fs::create_dir_all(&escape_root).expect("Should create escape_root");
        fs::create_dir_all(&outside_root).expect("Should create outside_root");
        let outside_file = outside_root.join("secret.fol");
        fs::write(&outside_file, "fun[] secret(): int = { return 0; };\n")
            .expect("Should write outside.fol");
        symlink(&outside_file, escape_root.join("escape.fol"))
            .expect("Should create escaping file symlink");

        let escape_err = from_dir(escape_root.to_str().expect("UTF-8 path"))
            .expect_err("Escaping .fol symlink must be rejected");
        assert!(
            matches!(escape_err, StreamError::InvalidPath(_)),
            "Expected InvalidPath for escaping symlink, got {:?}",
            escape_err
        );
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_skips_dangling_non_fol_symlinks_but_rejects_dangling_fol_symlinks() {
        use std::os::unix::fs::symlink;

        let root = fol_testkit::TempFixture::new("fol_stream_dangling_symlink");
        fs::create_dir_all(&root).expect("Should create root");
        fs::write(
            root.join("main.fol"),
            "fun[] main(): int = { return 1; };\n",
        )
        .expect("Should write main.fol");
        symlink("/nonexistent/target", root.join("dangling.link"))
            .expect("Should create dangling non-.fol symlink");

        let discovered = from_dir(root.to_str().expect("UTF-8 path"))
            .expect("Dangling non-.fol symlink should be skipped");
        assert_eq!(discovered.len(), 1);
        assert!(discovered[0].ends_with("main.fol"));

        symlink("/nonexistent/missing.fol", root.join("dangling.fol"))
            .expect("Should create dangling .fol symlink");
        let dangling_fol_err = from_dir(root.to_str().expect("UTF-8 path"))
            .expect_err("Dangling .fol symlink must still be rejected");
        assert!(matches!(dangling_fol_err, StreamError::InvalidPath(_)));
    }

    #[cfg(unix)]
    #[test]
    fn from_dir_ignores_non_fol_symlinks_to_fol_files_and_rejects_non_regular_fol_targets() {
        use std::os::unix::fs::symlink;
        use std::process::Command;

        let root = fol_testkit::TempFixture::new("fol_stream_non_fol_symlink");
        let outside = fol_testkit::TempFixture::new("fol_stream_non_fol_outside");
        fs::create_dir_all(&root).expect("Should create root");
        fs::create_dir_all(&outside).expect("Should create outside");
        let main_fol = root.join("main.fol");
        fs::write(&main_fol, "fun[] main(): int = { return 1; };\n").expect("write main.fol");
        let ext_fol = outside.join("ext.fol");
        fs::write(&ext_fol, "fun[] ext(): int = { return 2; };\n").expect("write ext.fol");

        symlink(&main_fol, root.join("main.bak")).expect("symlink in-root .fol via non-.fol name");
        symlink(&ext_fol, root.join("ext.bak")).expect("symlink external .fol via non-.fol name");

        let discovered = from_dir(root.to_str().expect("UTF-8 path"))
            .expect("non-.fol symlinks should not duplicate or error");
        assert_eq!(discovered.len(), 1);
        assert!(discovered[0].ends_with("main.fol"));

        let fifo_path = root.join("non_regular.fifo");
        let status = Command::new("mkfifo")
            .arg(&fifo_path)
            .status()
            .expect("mkfifo should run");
        assert!(status.success(), "mkfifo should succeed");
        symlink(&fifo_path, root.join("fifo.fol")).expect("symlink .fol -> fifo");
        let non_reg_err = from_dir(root.to_str().expect("UTF-8 path"))
            .expect_err("non-regular .fol symlink target must be rejected");
        assert!(matches!(non_reg_err, StreamError::InvalidPath(_)));
    }
}
