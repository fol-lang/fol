//! `pkg-config` discovery and ELF `DT_NEEDED` topological dependency sorting.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::Command;

use fol_build::BuildCImportProviderKind;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedPkgConfig {
    pub package: String,
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<String>,
    pub lib_dirs: Vec<PathBuf>,
    pub libs: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PkgConfigError {
    ToolMissing(String),
    CommandFailed {
        package: String,
        detail: String,
    },
    HeaderNotFound {
        package: String,
        header: String,
        searched: Vec<PathBuf>,
    },
    AmbiguousLibrary {
        package: String,
        candidates: Vec<String>,
    },
    NoLibraries {
        package: String,
    },
    LibraryNotFound {
        package: String,
        library: String,
        kind: BuildCImportProviderKind,
        searched: Vec<PathBuf>,
    },
    LoaderFailed {
        provider: PathBuf,
        detail: String,
    },
    Io {
        path: PathBuf,
        detail: String,
    },
}

impl std::fmt::Display for PkgConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::ToolMissing(detail) => write!(f, "pkg-config tool unavailable: {detail}"),
            Self::CommandFailed { package, detail } => {
                write!(f, "pkg-config failed for '{package}': {detail}")
            }
            Self::HeaderNotFound {
                package,
                header,
                searched,
            } => write!(
                f,
                "pkg-config package '{package}' does not contain header '{header}' (searched {} include dir(s))",
                searched.len()
            ),
            Self::AmbiguousLibrary {
                package,
                candidates,
            } => write!(
                f,
                "pkg-config package '{package}' exposes multiple libraries ({}); select one with pkg.library(\"name\")",
                candidates.join(", ")
            ),
            Self::NoLibraries { package } => {
                write!(f, "pkg-config package '{package}' declares no libraries (-l)")
            }
            Self::LibraryNotFound {
                package,
                library,
                kind,
                searched,
            } => write!(
                f,
                "pkg-config package '{package}' library '{library}' ({kind:?}) was not found (searched {} dir(s))",
                searched.len()
            ),
            Self::LoaderFailed { provider, detail } => write!(
                f,
                "could not inspect shared library dependencies of '{}': {detail}",
                provider.display()
            ),
            Self::Io { path, detail } => write!(f, "I/O error on '{}': {detail}", path.display()),
        }
    }
}

impl std::error::Error for PkgConfigError {}

pub fn resolve_pkg_config(package: &str) -> Result<ResolvedPkgConfig, PkgConfigError> {
    if package.is_empty() || package.starts_with('-') {
        return Err(PkgConfigError::CommandFailed {
            package: package.to_string(),
            detail: "pkg-config package name must not be empty or start with '-'".to_string(),
        });
    }
    let tool = std::env::var_os("PKG_CONFIG")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("pkg-config"));
    let cache_key = (
        tool.clone(),
        std::env::var_os("PKG_CONFIG_PATH"),
        std::env::var_os("PKG_CONFIG_LIBDIR"),
        package.to_string(),
    );
    type PkgConfigCacheKey = (
        PathBuf,
        Option<std::ffi::OsString>,
        Option<std::ffi::OsString>,
        String,
    );
    type PkgConfigCache =
        std::sync::Mutex<std::collections::HashMap<PkgConfigCacheKey, ResolvedPkgConfig>>;
    static CACHE: std::sync::OnceLock<PkgConfigCache> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&cache_key)
        .cloned()
    {
        return Ok(hit);
    }
    let output = Command::new(&tool)
        .args(["--cflags", "--libs", "--", package])
        .output()
        .map_err(|error| PkgConfigError::ToolMissing(error.to_string()))?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        let detail = if stderr.is_empty() {
            format!("exit status {}", output.status)
        } else {
            stderr
        };
        return Err(PkgConfigError::CommandFailed {
            package: package.to_string(),
            detail,
        });
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let resolved = parse_pkg_config_flags(package, &stdout);
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(cache_key, resolved.clone());
    Ok(resolved)
}

/// Resolves a pkg-config package, falling back to host compiler library lookup
/// for standard toolchain libraries (e.g. `m`) that ship without a `.pc` file.
pub fn resolve_pkg_config_for_compiler(
    package: &str,
    compiler: &Path,
) -> Result<ResolvedPkgConfig, PkgConfigError> {
    if package.is_empty() || package.starts_with('-') {
        return Err(PkgConfigError::CommandFailed {
            package: package.to_string(),
            detail: "pkg-config package name must not be empty or start with '-'".to_string(),
        });
    }
    match resolve_pkg_config(package) {
        Ok(resolved) => Ok(resolved),
        Err(err) => {
            let lib_name = package.strip_prefix("lib").unwrap_or(package);
            let has_shared =
                compiler_print_file_name(compiler, &format!("lib{lib_name}.so")).is_some();
            let has_static = !has_shared
                && compiler_print_file_name(compiler, &format!("lib{lib_name}.a")).is_some();
            if has_shared || has_static {
                Ok(ResolvedPkgConfig {
                    package: package.to_string(),
                    include_dirs: Vec::new(),
                    defines: Vec::new(),
                    lib_dirs: Vec::new(),
                    libs: vec![lib_name.to_string()],
                })
            } else {
                Err(err)
            }
        }
    }
}

fn parse_pkg_config_flags(package: &str, flags: &str) -> ResolvedPkgConfig {
    let words = split_shell_words(flags);
    let mut include_dirs = Vec::new();
    let mut defines = Vec::new();
    let mut lib_dirs = Vec::new();
    let mut libs = Vec::new();

    let mut i = 0;
    while i < words.len() {
        let word = &words[i];
        if word == "-I" || word == "-isystem" {
            if let Some(next) = words.get(i + 1) {
                push_unique_path(&mut include_dirs, PathBuf::from(next));
                i += 2;
                continue;
            }
        } else if let Some(rest) = word.strip_prefix("-I") {
            if !rest.is_empty() {
                push_unique_path(&mut include_dirs, PathBuf::from(rest));
            }
        } else if word == "-D" {
            if let Some(next) = words.get(i + 1) {
                push_unique_string(&mut defines, next.clone());
                i += 2;
                continue;
            }
        } else if let Some(rest) = word.strip_prefix("-D") {
            if !rest.is_empty() {
                push_unique_string(&mut defines, rest.to_string());
            }
        } else if word == "-L" {
            if let Some(next) = words.get(i + 1) {
                push_unique_path(&mut lib_dirs, PathBuf::from(next));
                i += 2;
                continue;
            }
        } else if let Some(rest) = word.strip_prefix("-L") {
            if !rest.is_empty() {
                push_unique_path(&mut lib_dirs, PathBuf::from(rest));
            }
        } else if word == "-l" {
            if let Some(next) = words.get(i + 1) {
                push_unique_string(&mut libs, next.clone());
                i += 2;
                continue;
            }
        } else if let Some(rest) = word.strip_prefix("-l") {
            if !rest.is_empty() {
                push_unique_string(&mut libs, rest.to_string());
            }
        }
        i += 1;
    }

    ResolvedPkgConfig {
        package: package.to_string(),
        include_dirs,
        defines,
        lib_dirs,
        libs,
    }
}

impl ResolvedPkgConfig {
    pub fn resolve_header(
        &self,
        rel: &str,
        compiler: &Path,
    ) -> Result<(PathBuf, Vec<String>), PkgConfigError> {
        let mut search_dirs = self.include_dirs.clone();
        if let Ok(mut host_search) = probe_host_includes(compiler) {
            for dir in host_search.drain(..) {
                push_unique_path(&mut search_dirs, dir);
            }
        }
        for dir in &search_dirs {
            let candidate = dir.join(rel);
            if candidate.is_file() {
                let canonical = candidate
                    .canonicalize()
                    .map_err(|error| PkgConfigError::Io {
                        path: candidate,
                        detail: error.to_string(),
                    })?;
                let mut roots: Vec<String> = self
                    .include_dirs
                    .iter()
                    .filter_map(|d| d.canonicalize().ok())
                    .map(|d| d.to_string_lossy().into_owned())
                    .collect();
                if let Ok(canon_dir) = dir.canonicalize() {
                    let s = canon_dir.to_string_lossy().into_owned();
                    if !roots.contains(&s) {
                        roots.push(s);
                    }
                }
                return Ok((canonical, roots));
            }
        }
        Err(PkgConfigError::HeaderNotFound {
            package: self.package.clone(),
            header: rel.to_string(),
            searched: search_dirs,
        })
    }

    pub fn resolve_library(
        &self,
        explicit_name: Option<&str>,
        kind: BuildCImportProviderKind,
        compiler: &Path,
    ) -> Result<PathBuf, PkgConfigError> {
        let lib_name = match explicit_name {
            Some(name) => {
                let stem = name.strip_prefix("-l").unwrap_or(name);
                stem.strip_prefix("lib").unwrap_or(stem).to_string()
            }
            None => match self.libs.as_slice() {
                [] => {
                    return Err(PkgConfigError::NoLibraries {
                        package: self.package.clone(),
                    })
                }
                [single] => single.clone(),
                many => {
                    let stripped = self.package.strip_prefix("lib").unwrap_or(&self.package);
                    if let Some(matched) = many
                        .iter()
                        .find(|lib| lib.as_str() == self.package || lib.as_str() == stripped)
                    {
                        matched.clone()
                    } else {
                        return Err(PkgConfigError::AmbiguousLibrary {
                            package: self.package.clone(),
                            candidates: many.to_vec(),
                        });
                    }
                }
            },
        };

        let ext = match kind {
            BuildCImportProviderKind::Static => "a",
            BuildCImportProviderKind::Shared | BuildCImportProviderKind::Dynamic => "so",
            BuildCImportProviderKind::Object => "o",
        };
        let filename = format!("lib{lib_name}.{ext}");

        for dir in &self.lib_dirs {
            let candidate = dir.join(&filename);
            if candidate.is_file() {
                return finalize_library_path(&candidate, kind);
            }
        }

        if let Some(found) = compiler_print_file_name(compiler, &filename) {
            return finalize_library_path(&found, kind);
        }

        Err(PkgConfigError::LibraryNotFound {
            package: self.package.clone(),
            library: lib_name,
            kind,
            searched: self.lib_dirs.clone(),
        })
    }
}

fn finalize_library_path(
    candidate: &Path,
    kind: BuildCImportProviderKind,
) -> Result<PathBuf, PkgConfigError> {
    let canonical = candidate
        .canonicalize()
        .map_err(|error| PkgConfigError::Io {
            path: candidate.to_path_buf(),
            detail: error.to_string(),
        })?;
    if matches!(
        kind,
        BuildCImportProviderKind::Shared | BuildCImportProviderKind::Dynamic
    ) {
        if let Some(target) = unwrap_linker_script(&canonical) {
            return target.canonicalize().map_err(|error| PkgConfigError::Io {
                path: target,
                detail: error.to_string(),
            });
        }
    }
    Ok(canonical)
}

/// Extracts the primary shared object from a GNU ld text script (e.g. glibc `libm.so`).
fn unwrap_linker_script(path: &Path) -> Option<PathBuf> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 16 * 1024 {
        return None;
    }
    let bytes = std::fs::read(path).ok()?;
    if bytes.starts_with(b"\x7fELF") {
        return None;
    }
    let text = std::str::from_utf8(&bytes).ok()?;
    if !text.contains("GROUP") && !text.contains("INPUT") {
        return None;
    }
    let parent = path.parent();
    for token in text.split(|c: char| c.is_whitespace() || matches!(c, '(' | ')' | ',' | ';')) {
        if token.is_empty() || token == "GROUP" || token == "INPUT" || token == "AS_NEEDED" {
            continue;
        }
        let candidate = if Path::new(token).is_absolute() {
            PathBuf::from(token)
        } else if let Some(dir) = parent {
            dir.join(token)
        } else {
            continue;
        };
        if candidate.is_file() {
            use std::io::Read;
            let mut head = [0u8; 4];
            if std::fs::File::open(&candidate)
                .and_then(|mut file| file.read_exact(&mut head))
                .is_ok()
                && head == *b"\x7fELF"
            {
                return Some(candidate);
            }
        }
    }
    None
}

/// Discover and topologically sort all transitive shared-library dependencies
pub(crate) fn probe_cache_dir() -> Option<PathBuf> {
    if std::env::var_os("FOL_NO_INTEROP_CACHE").is_some() {
        return None;
    }
    let dir = std::env::var_os("FOL_CACHE_DIR")
        .filter(|v| !v.is_empty())
        .map(|d| PathBuf::from(d).join("interop").join("probes"))
        .or_else(|| {
            std::env::var_os("XDG_CACHE_HOME")
                .filter(|v| !v.is_empty())
                .map(|d| PathBuf::from(d).join("fol").join("interop").join("probes"))
        })
        .or_else(|| {
            std::env::var_os("HOME").filter(|v| !v.is_empty()).map(|h| {
                PathBuf::from(h)
                    .join(".cache")
                    .join("fol")
                    .join("interop")
                    .join("probes")
            })
        })?;
    std::fs::create_dir_all(&dir).ok()?;
    Some(dir)
}

pub(crate) fn write_probe_cache_atomic(path: &Path, contents: &[u8]) {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let tmp = path.with_extension(format!("tmp.{}.{nanos}", std::process::id()));
    if std::fs::write(&tmp, contents).is_ok() && std::fs::rename(&tmp, path).is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
}

fn shared_dep_disk_cache_path(key: &SharedDepCacheKey) -> Option<PathBuf> {
    let dir = probe_cache_dir()?;
    let mtime_ns = key
        .2
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut material = Vec::new();
    material.extend_from_slice(b"shared_deps_v1\0");
    material.extend_from_slice(key.0.as_os_str().as_encoded_bytes());
    material.push(0);
    material.extend_from_slice(&key.1.to_le_bytes());
    material.extend_from_slice(&mtime_ns.to_le_bytes());
    material.extend_from_slice(key.3.as_os_str().as_encoded_bytes());
    material.push(0);
    if let Some(ld) = &key.4 {
        material.extend_from_slice(ld.as_encoded_bytes());
    }
    let hex = fol_abi::format_sha256_hex(&fol_abi::sha256(&material));
    Some(dir.join(format!("sdep_{}.txt", &hex[..32])))
}

/// of `provider` so every dependency follows every parent that needs it.
pub fn resolve_shared_dependencies(
    provider: &Path,
    compiler: &Path,
) -> Result<Vec<PathBuf>, PkgConfigError> {
    let provider_canon = provider
        .canonicalize()
        .map_err(|error| PkgConfigError::Io {
            path: provider.to_path_buf(),
            detail: error.to_string(),
        })?;
    let cache_key = shared_dep_cache_key(&provider_canon, compiler);
    if let Some(key) = cache_key.as_ref() {
        if let Ok(guard) = shared_dep_cache().lock() {
            if let Some(cached) = guard.get(key) {
                return Ok(cached.clone());
            }
        }
        if let Some(disk_path) = shared_dep_disk_cache_path(key) {
            if let Ok(text) = std::fs::read_to_string(&disk_path) {
                let paths: Vec<PathBuf> = text
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(PathBuf::from)
                    .collect();
                if paths.iter().all(|p| p.is_file()) {
                    if let Ok(mut guard) = shared_dep_cache().lock() {
                        guard.insert(key.clone(), paths.clone());
                    }
                    return Ok(paths);
                }
            }
        }
    }
    let ldd_output = list_dynamic_dependencies(&provider_canon, compiler)?;

    let mut soname_to_path: BTreeMap<String, PathBuf> = BTreeMap::new();
    let mut ordered_paths: Vec<PathBuf> = Vec::new();
    let mut seen_paths: BTreeSet<PathBuf> = BTreeSet::new();

    for line in ldd_output.lines() {
        let trimmed = line.trim();
        let (soname, raw_path) = if let Some((left, right)) = trimmed.split_once("=>") {
            let soname = left.trim();
            let path_part = right.split_whitespace().next().unwrap_or("");
            if !path_part.starts_with('/') {
                continue;
            }
            (soname.to_string(), PathBuf::from(path_part))
        } else if trimmed.starts_with('/') {
            let path_part = trimmed.split_whitespace().next().unwrap_or("");
            let path = PathBuf::from(path_part);
            let soname = path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            (soname, path)
        } else {
            continue;
        };

        if !raw_path.is_file() {
            continue;
        }
        let canon = raw_path.canonicalize().unwrap_or(raw_path.clone());
        if canon == provider_canon {
            continue;
        }
        if !soname.is_empty() {
            soname_to_path.insert(soname, canon.clone());
        }
        if let Some(base) = raw_path.file_name().and_then(|n| n.to_str()) {
            soname_to_path.insert(base.to_string(), canon.clone());
        }
        if let Some(base) = canon.file_name().and_then(|n| n.to_str()) {
            soname_to_path.insert(base.to_string(), canon.clone());
        }
        if seen_paths.insert(canon.clone()) {
            ordered_paths.push(canon);
        }
    }

    let sorted = topo_sort_shared_libraries(&ordered_paths, &soname_to_path);
    if let Some(key) = cache_key {
        if let Some(disk_path) = shared_dep_disk_cache_path(&key) {
            let mut body = String::new();
            for p in &sorted {
                if let Some(s) = p.to_str() {
                    body.push_str(s);
                    body.push('\n');
                }
            }
            if sorted.iter().all(|p| p.to_str().is_some()) {
                write_probe_cache_atomic(&disk_path, body.as_bytes());
            }
        }
        if let Ok(mut guard) = shared_dep_cache().lock() {
            guard.insert(key, sorted.clone());
        }
    }
    Ok(sorted)
}

type SharedDepCacheKey = (
    PathBuf,
    u64,
    std::time::SystemTime,
    PathBuf,
    Option<std::ffi::OsString>,
);
type SharedDepCacheMap = std::collections::HashMap<SharedDepCacheKey, Vec<PathBuf>>;

fn shared_dep_cache() -> &'static std::sync::Mutex<SharedDepCacheMap> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<SharedDepCacheMap>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn shared_dep_cache_key(provider_canon: &Path, compiler: &Path) -> Option<SharedDepCacheKey> {
    shared_dep_cache_key_with_ld_library_path(
        provider_canon,
        compiler,
        std::env::var_os("LD_LIBRARY_PATH"),
    )
}

fn shared_dep_cache_key_with_ld_library_path(
    provider_canon: &Path,
    compiler: &Path,
    ld_library_path: Option<std::ffi::OsString>,
) -> Option<SharedDepCacheKey> {
    let meta = std::fs::metadata(provider_canon).ok()?;
    let modified = meta.modified().ok()?;
    let compiler_canon = compiler
        .canonicalize()
        .unwrap_or_else(|_| compiler.to_path_buf());
    Some((
        provider_canon.to_path_buf(),
        meta.len(),
        modified,
        compiler_canon,
        ld_library_path,
    ))
}

fn topo_sort_shared_libraries(
    ordered_paths: &[PathBuf],
    soname_to_path: &BTreeMap<String, PathBuf>,
) -> Vec<PathBuf> {
    let n = ordered_paths.len();
    if n <= 1 {
        return ordered_paths.to_vec();
    }

    let index_of: BTreeMap<&Path, usize> = ordered_paths
        .iter()
        .enumerate()
        .map(|(i, p)| (p.as_path(), i))
        .collect();
    let mut adj: Vec<BTreeSet<usize>> = vec![BTreeSet::new(); n];
    let mut in_degree: Vec<usize> = vec![0; n];

    for (u, lib_path) in ordered_paths.iter().enumerate() {
        let is_loader = lib_path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with("ld-linux") || name.starts_with("ld-musl"));
        if is_loader {
            continue;
        }
        let needed = read_elf_dt_needed(lib_path).unwrap_or_default();
        for soname in needed {
            if let Some(dep_path) = soname_to_path.get(&soname) {
                if let Some(&v) = index_of.get(dep_path.as_path()) {
                    if v != u && adj[u].insert(v) {
                        in_degree[v] += 1;
                    }
                }
            }
        }
    }

    let mut queue: VecDeque<usize> = VecDeque::new();
    for (i, &deg) in in_degree.iter().enumerate() {
        if deg == 0 {
            queue.push_back(i);
        }
    }

    let mut result = Vec::with_capacity(n);
    let mut emitted = vec![false; n];
    while let Some(u) = queue.pop_front() {
        if emitted[u] {
            continue;
        }
        emitted[u] = true;
        result.push(ordered_paths[u].clone());
        for &v in &adj[u] {
            in_degree[v] = in_degree[v].saturating_sub(1);
            if in_degree[v] == 0 {
                queue.push_back(v);
            }
        }
    }
    for (i, path) in ordered_paths.iter().enumerate() {
        if !emitted[i] {
            result.push(path.clone());
        }
    }
    result
}

fn list_dynamic_dependencies(provider: &Path, compiler: &Path) -> Result<String, PkgConfigError> {
    if let Some(loader) = discover_dynamic_linker(compiler) {
        let output = Command::new(&loader)
            .arg("--list")
            .arg(provider)
            .output()
            .map_err(|error| PkgConfigError::LoaderFailed {
                provider: provider.to_path_buf(),
                detail: error.to_string(),
            })?;
        if output.status.success() {
            return Ok(String::from_utf8_lossy(&output.stdout).into_owned());
        }
    }
    let output = Command::new("ldd")
        .arg(provider)
        .output()
        .map_err(|error| PkgConfigError::LoaderFailed {
            provider: provider.to_path_buf(),
            detail: error.to_string(),
        })?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(PkgConfigError::LoaderFailed {
            provider: provider.to_path_buf(),
            detail: if stderr.is_empty() {
                format!("ldd exited with {}", output.status)
            } else {
                stderr
            },
        });
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn discover_dynamic_linker(compiler: &Path) -> Option<PathBuf> {
    if let Some(nix_cc) = std::env::var_os("NIX_CC") {
        let marker = PathBuf::from(nix_cc).join("nix-support/dynamic-linker");
        if let Ok(text) = std::fs::read_to_string(&marker) {
            let loader = PathBuf::from(text.trim());
            if loader.is_file() {
                return Some(loader);
            }
        }
    }
    if let Some(bin_dir) = compiler.parent() {
        if let Some(prefix) = bin_dir.parent() {
            let marker = prefix.join("nix-support/dynamic-linker");
            if let Ok(text) = std::fs::read_to_string(&marker) {
                let loader = PathBuf::from(text.trim());
                if loader.is_file() {
                    return Some(loader);
                }
            }
        }
    }
    None
}

fn compiler_print_file_name(compiler: &Path, filename: &str) -> Option<PathBuf> {
    type Key = (PathBuf, String);
    type Map = std::collections::HashMap<Key, Option<PathBuf>>;
    static CACHE: std::sync::OnceLock<std::sync::Mutex<Map>> = std::sync::OnceLock::new();
    let cache = CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()));
    let key = (
        compiler
            .canonicalize()
            .unwrap_or_else(|_| compiler.to_path_buf()),
        filename.to_string(),
    );
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(&key)
        .cloned()
    {
        return hit;
    }
    let output = Command::new(compiler)
        .arg(format!("-print-file-name={filename}"))
        .output()
        .ok()?;
    let resolved = if output.status.success() {
        let trimmed = String::from_utf8_lossy(&output.stdout).trim().to_string();
        let path = PathBuf::from(&trimmed);
        path.is_file().then_some(path)
    } else {
        None
    };
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, resolved.clone());
    resolved
}

fn probe_host_includes(compiler: &Path) -> Result<Vec<PathBuf>, PkgConfigError> {
    let mut search = crate::source::HeaderSearch::default();
    search
        .extend_from_compiler(compiler)
        .map_err(|error| PkgConfigError::ToolMissing(error.to_string()))?;
    Ok(search
        .system_include_roots
        .into_iter()
        .map(PathBuf::from)
        .collect())
}

/// Extracts the `DT_SONAME` entry from an ELF64 shared object, if present.
pub fn read_elf_soname(path: &Path) -> Option<String> {
    read_elf_dynamic_strings(path, 14).and_then(|mut values| values.drain(..).next())
}

/// Minimal ELF64 parser extracting `DT_NEEDED` soname strings from `PT_DYNAMIC`.
fn read_elf_dt_needed(path: &Path) -> Option<Vec<String>> {
    read_elf_dynamic_strings(path, 1)
}

fn read_elf_dynamic_strings(path: &Path, target_tag: u64) -> Option<Vec<String>> {
    let bytes = std::fs::read(path).ok()?;
    if bytes.len() < 64 || &bytes[0..4] != b"\x7fELF" {
        return None;
    }
    let class = bytes[4];
    let endian = bytes[5];
    if class != 2 || endian != 1 {
        return None;
    }
    let read_u16 = |off: usize| -> Option<u16> {
        let end = off.checked_add(2)?;
        Some(u16::from_le_bytes(bytes.get(off..end)?.try_into().ok()?))
    };
    let read_u32 = |off: usize| -> Option<u32> {
        let end = off.checked_add(4)?;
        Some(u32::from_le_bytes(bytes.get(off..end)?.try_into().ok()?))
    };
    let read_u64 = |off: usize| -> Option<u64> {
        let end = off.checked_add(8)?;
        Some(u64::from_le_bytes(bytes.get(off..end)?.try_into().ok()?))
    };

    let e_phoff = usize::try_from(read_u64(32)?).ok()?;
    let e_phentsize = read_u16(54)? as usize;
    let e_phnum = read_u16(56)? as usize;
    if e_phentsize < 56 {
        return None;
    }

    const PT_LOAD: u32 = 1;
    const PT_DYNAMIC: u32 = 2;
    const DT_NULL: u64 = 0;
    const DT_STRTAB: u64 = 5;

    let mut loads: Vec<(u64, u64, u64)> = Vec::new();
    let mut dyn_segment: Option<(usize, usize)> = None;

    for i in 0..e_phnum {
        let base = e_phoff.checked_add(i.checked_mul(e_phentsize)?)?;
        let p_type = read_u32(base)?;
        let p_offset = read_u64(base.checked_add(8)?)?;
        let p_vaddr = read_u64(base.checked_add(16)?)?;
        let p_filesz = read_u64(base.checked_add(32)?)?;
        if p_type == PT_LOAD {
            loads.push((p_vaddr, p_offset, p_filesz));
        } else if p_type == PT_DYNAMIC {
            dyn_segment = Some((
                usize::try_from(p_offset).ok()?,
                usize::try_from(p_filesz).ok()?,
            ));
        }
    }

    let (dyn_off, dyn_sz) = dyn_segment?;
    let mut strtab_vaddr: Option<u64> = None;
    let mut str_offsets: Vec<u64> = Vec::new();

    let mut pos = dyn_off;
    let end = dyn_off.checked_add(dyn_sz)?;
    if end > bytes.len() {
        return None;
    }
    while let Some(next_pos) = pos.checked_add(16) {
        if next_pos > end {
            break;
        }
        let tag = read_u64(pos)?;
        let val = read_u64(pos.checked_add(8)?)?;
        if tag == DT_NULL {
            break;
        } else if tag == DT_STRTAB {
            strtab_vaddr = Some(val);
        } else if tag == target_tag {
            str_offsets.push(val);
        }
        pos = next_pos;
    }

    let strtab_vaddr = strtab_vaddr?;
    let strtab_file_off = loads.iter().find_map(|&(vaddr, offset, filesz)| {
        let end_vaddr = vaddr.checked_add(filesz)?;
        if strtab_vaddr >= vaddr && strtab_vaddr < end_vaddr {
            let delta = strtab_vaddr - vaddr;
            usize::try_from(offset.checked_add(delta)?).ok()
        } else {
            None
        }
    })?;

    let mut values = Vec::with_capacity(str_offsets.len());
    for rel in str_offsets {
        let start = strtab_file_off.checked_add(usize::try_from(rel).ok()?)?;
        let tail = bytes.get(start..)?;
        let nul = tail.iter().position(|&b| b == 0)?;
        if let Ok(name) = std::str::from_utf8(&tail[..nul]) {
            values.push(name.to_string());
        }
    }
    Some(values)
}

fn split_shell_words(input: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = input.chars().peekable();
    let mut quote: Option<char> = None;

    while let Some(ch) = chars.next() {
        match quote {
            Some(q) if ch == q => quote = None,
            Some('\'') => current.push(ch),
            Some('"') if ch == '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            }
            Some(_) => current.push(ch),
            None => match ch {
                '\'' | '"' => quote = Some(ch),
                '\\' => {
                    if let Some(next) = chars.next() {
                        current.push(next);
                    }
                }
                c if c.is_whitespace() => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(ch),
            },
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

fn push_unique_path(list: &mut Vec<PathBuf>, value: PathBuf) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn push_unique_string(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_pkg_config_flags, split_shell_words, unwrap_linker_script};
    use std::path::PathBuf;

    #[test]
    fn parses_cflags_and_libs_including_separated_and_quoted_flags() {
        let parsed = parse_pkg_config_flags(
            "libzmq",
            "-I/nix/store/zmq/include -isystem \"/opt/my sdk/include\" -DZMQ_BUILD_DRAFT_API=1 -D FOO -L/nix/store/zmq/lib -lzmq -l sodium",
        );
        assert_eq!(
            parsed.include_dirs,
            vec![
                PathBuf::from("/nix/store/zmq/include"),
                PathBuf::from("/opt/my sdk/include"),
            ]
        );
        assert_eq!(parsed.defines, vec!["ZMQ_BUILD_DRAFT_API=1", "FOO"]);
        assert_eq!(parsed.lib_dirs, vec![PathBuf::from("/nix/store/zmq/lib")]);
        assert_eq!(parsed.libs, vec!["zmq", "sodium"]);
    }

    #[test]
    fn shell_word_splitter_handles_escapes_and_quotes() {
        assert_eq!(
            split_shell_words(r#"-I/a\ b 'single quoted' "double \"quoted\"""#),
            vec!["-I/a b", "single quoted", "double \"quoted\""]
        );
    }

    #[test]
    fn unwraps_gnu_ld_linker_script_to_real_elf_shared_library() {
        let dir = fol_testkit::TempFixture::new("fol_ld_script");
        std::fs::create_dir_all(dir.path()).expect("temp dir");
        let real_so = dir.path().join("libm.so.6");
        std::fs::write(&real_so, b"\x7fELF\x02\x01\x01\x00").expect("write elf header");
        let script = dir.path().join("libm.so");
        std::fs::write(
            &script,
            format!(
                "/* GNU ld script */\nOUTPUT_FORMAT(elf64-x86-64)\nGROUP ( {} AS_NEEDED ( /nonexistent/libmvec.so.1 ) )\n",
                real_so.display()
            ),
        )
        .expect("write linker script");

        assert_eq!(unwrap_linker_script(&script), Some(real_so));
    }

    #[test]
    fn rejects_leading_dash_pkg_config_names() {
        let err = super::resolve_pkg_config("--version").unwrap_err();
        assert!(matches!(err, super::PkgConfigError::CommandFailed { .. }));
        let err =
            super::resolve_pkg_config_for_compiler("-lfoo", std::path::Path::new("/bin/false"))
                .unwrap_err();
        assert!(matches!(err, super::PkgConfigError::CommandFailed { .. }));
    }

    #[test]
    fn resolve_library_strips_dash_l_and_lib_prefixes() {
        let dir = fol_testkit::TempFixture::new("fol_pkg_lib_strip");
        std::fs::create_dir_all(dir.path()).expect("temp dir");
        let libm = dir.path().join("libm.a");
        let libz = dir.path().join("libz.a");
        let libfoo = dir.path().join("libfoo.a");
        std::fs::write(&libm, b"!<arch>\n").expect("write libm");
        std::fs::write(&libz, b"!<arch>\n").expect("write libz");
        std::fs::write(&libfoo, b"!<arch>\n").expect("write libfoo");

        let resolved = super::ResolvedPkgConfig {
            package: "test".to_string(),
            include_dirs: Vec::new(),
            defines: Vec::new(),
            lib_dirs: vec![dir.path().to_path_buf()],
            libs: Vec::new(),
        };
        let kind = fol_build::BuildCImportProviderKind::Static;
        let fake_cc = std::path::Path::new("/nonexistent-cc");
        assert_eq!(
            resolved
                .resolve_library(Some("-lm"), kind, fake_cc)
                .unwrap(),
            libm.canonicalize().unwrap()
        );
        assert_eq!(
            resolved
                .resolve_library(Some("libz"), kind, fake_cc)
                .unwrap(),
            libz.canonicalize().unwrap()
        );
        assert_eq!(
            resolved
                .resolve_library(Some("-lfoo"), kind, fake_cc)
                .unwrap(),
            libfoo.canonicalize().unwrap()
        );
    }

    #[test]
    fn read_elf_dynamic_strings_rejects_overflowing_and_truncated_headers() {
        let dir = fol_testkit::TempFixture::new("fol_elf_overflow");
        std::fs::create_dir_all(dir.path()).expect("temp dir");
        let elf_path = dir.path().join("bad.so");
        let mut bytes = vec![0u8; 128];
        bytes[0..4].copy_from_slice(b"\x7fELF");
        bytes[4] = 2; // 64-bit
        bytes[5] = 1; // little-endian
        bytes[32..40].copy_from_slice(&64u64.to_le_bytes()); // e_phoff
        bytes[54..56].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        bytes[56..58].copy_from_slice(&1u16.to_le_bytes()); // e_phnum
                                                            // PT_DYNAMIC with huge p_filesz
        bytes[64..68].copy_from_slice(&2u32.to_le_bytes());
        bytes[72..80].copy_from_slice(&64u64.to_le_bytes()); // p_offset
        bytes[96..104].copy_from_slice(&u64::MAX.to_le_bytes()); // p_filesz
        std::fs::write(&elf_path, &bytes).expect("write malformed elf");

        assert_eq!(super::read_elf_soname(&elf_path), None);
        assert_eq!(super::read_elf_dt_needed(&elf_path), None);
    }

    #[test]
    fn shared_dep_cache_key_tracks_ld_library_path() {
        let dir = fol_testkit::TempFixture::new("fol_shared_dep_cache_key");
        std::fs::create_dir_all(dir.path()).expect("temp dir");
        let lib = dir.path().join("libdemo.so");
        std::fs::write(&lib, b"\x7fELF").expect("write dummy lib");
        let lib_canon = lib.canonicalize().expect("canonicalize dummy lib");
        let fake_cc = std::path::Path::new("/nonexistent-cc");

        let unset = super::shared_dep_cache_key_with_ld_library_path(&lib_canon, fake_cc, None)
            .expect("cache key without LD_LIBRARY_PATH");
        let first = super::shared_dep_cache_key_with_ld_library_path(
            &lib_canon,
            fake_cc,
            Some(std::ffi::OsString::from("/opt/a")),
        )
        .expect("cache key with first LD_LIBRARY_PATH");
        let second = super::shared_dep_cache_key_with_ld_library_path(
            &lib_canon,
            fake_cc,
            Some(std::ffi::OsString::from("/opt/b")),
        )
        .expect("cache key with second LD_LIBRARY_PATH");
        let from_env =
            super::shared_dep_cache_key(&lib_canon, fake_cc).expect("cache key from environment");

        assert_ne!(unset, first);
        assert_ne!(first, second);
        assert_eq!(from_env.4, std::env::var_os("LD_LIBRARY_PATH"));
    }
}
