use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use parc::{
    contract::{
        CType, CTypeKind, CallingConvention, CompleteSourcePackage, CompletionBlocker,
        DeclarationId, DeclarationOccurrence, FunctionPrototype, IncompleteSource,
        RecordCompleteness, Selection, SourceDeclarationKind, SourceFile, TargetSpec,
        TypeQualifiers,
    },
    scan::{
        scan_headers, PathMapping, PathMappingError, PathMappingRule, PreprocessorMode, ScanConfig,
        ScanConfigError, ScanError,
    },
};

/// Parameter extracted from a header declaration resolved through a runtime proc loader.
#[derive(Debug, Clone)]
pub(crate) struct LoaderParameter {
    pub name: Option<String>,
    pub ty: CType,
}

/// Header function or `PFN*PROC` typedef resolved via a runtime proc-address loader.
#[derive(Debug, Clone)]
pub(crate) struct LoaderFunctionDecl {
    pub symbol: String,
    pub return_type: CType,
    pub parameters: Vec<LoaderParameter>,
    pub variadic: bool,
    pub calling_convention: CallingConvention,
    pub occurrences: Vec<DeclarationOccurrence>,
}

/// Alias, record, enum, and file tables captured from PARC for loader-projected signatures.
#[derive(Debug, Clone, Default)]
pub(crate) struct LoaderTypeContext {
    pub aliases: BTreeMap<DeclarationId, CType>,
    pub alias_names: BTreeMap<String, CType>,
    pub record_names: BTreeMap<DeclarationId, String>,
    pub enum_names: BTreeMap<DeclarationId, String>,
    pub files: Vec<SourceFile>,
}

/// Scan one package-local header through PARC and require a complete supported
/// declaration closure before any native inspection or generated-file work.
#[cfg(test)]
pub(crate) fn scan_complete_header(
    package_root: &Path,
    header: &Path,
    target: &TargetSpec,
    wanted: Option<&BTreeSet<String>>,
    opaque_handles: &BTreeSet<String>,
    readable_records: &BTreeSet<String>,
    search: &HeaderSearch,
) -> Result<CompleteSourcePackage, InteropSourceError> {
    let empty_loaders = BTreeSet::new();
    let (complete, _, _) = scan_complete_header_with_loaders(
        package_root,
        header,
        target,
        wanted,
        &empty_loaders,
        opaque_handles,
        readable_records,
        search,
    )?;
    Ok(complete)
}

/// Scan one header through PARC, separating runtime proc-loaded routines from
/// ELF-linked routines while keeping all types reached by loader routines in the closure.
#[allow(clippy::too_many_arguments)]
pub(crate) fn scan_complete_header_with_loaders(
    package_root: &Path,
    header: &Path,
    target: &TargetSpec,
    wanted: Option<&BTreeSet<String>>,
    loader_symbols: &BTreeSet<String>,
    opaque_handles: &BTreeSet<String>,
    readable_records: &BTreeSet<String>,
    search: &HeaderSearch,
) -> Result<
    (
        CompleteSourcePackage,
        Vec<LoaderFunctionDecl>,
        LoaderTypeContext,
    ),
    InteropSourceError,
> {
    let root = canonical_directory(package_root)?;
    let header = canonical_file(header)?;
    let system_roots = search
        .system_include_roots
        .iter()
        .map(|include| canonical_directory(Path::new(include)))
        .collect::<Result<Vec<_>, _>>()?;
    if !header.starts_with(&root) && !system_roots.iter().any(|sys| header.starts_with(sys)) {
        return Err(InteropSourceError::HeaderOutsidePackage { root, header });
    }
    let mut extra_headers = Vec::with_capacity(search.extra_headers.len());
    for extra in &search.extra_headers {
        let canonical = canonical_file(extra)?;
        if !canonical.starts_with(&root)
            && !system_roots.iter().any(|sys| canonical.starts_with(sys))
        {
            return Err(InteropSourceError::HeaderOutsidePackage {
                root,
                header: canonical,
            });
        }
        extra_headers.push(canonical);
    }
    struct UmbrellaGuard(Option<PathBuf>);
    impl Drop for UmbrellaGuard {
        fn drop(&mut self) {
            if let Some(dir) = self.0.take() {
                let _ = std::fs::remove_dir_all(dir);
            }
        }
    }
    let mut _umbrella_guard = UmbrellaGuard(None);
    let mut umbrella_root: Option<PathBuf> = None;
    let entry_header = if extra_headers.is_empty() {
        header
    } else {
        let dir = create_exclusive_umbrella_dir(&std::env::temp_dir())?;
        let canonical_dir = canonical_directory(&dir)?;
        let umbrella_path = canonical_dir.join("umbrella.h");
        let mut contents = String::new();
        for path in std::iter::once(&header).chain(extra_headers.iter()) {
            if let Ok(rel) = path.strip_prefix(&root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                contents.push_str(&format!("#include \"{rel_str}\"\n"));
            } else if let Some(rel_str) = system_roots.iter().find_map(|sys| {
                path.strip_prefix(sys)
                    .ok()
                    .map(|rel| rel.to_string_lossy().replace('\\', "/"))
            }) {
                contents.push_str(&format!("#include <{rel_str}>\n"));
            } else {
                return Err(InteropSourceError::HeaderOutsidePackage {
                    root,
                    header: path.clone(),
                });
            }
        }
        std::fs::write(&umbrella_path, contents).map_err(|source| InteropSourceError::Io {
            operation: "write umbrella header",
            path: umbrella_path.clone(),
            source,
        })?;
        _umbrella_guard = UmbrellaGuard(Some(canonical_dir.clone()));
        umbrella_root = Some(canonical_dir);
        umbrella_path
    };
    let mut rules = vec![PathMappingRule::try_new(&root, "package")?];
    if let Some(ref dir) = umbrella_root {
        let covered = dir.starts_with(&root) || system_roots.iter().any(|sys| dir.starts_with(sys));
        if !covered {
            rules.push(PathMappingRule::try_new(dir, "umbrella")?);
        }
    }
    for (index, directory) in system_roots.iter().enumerate() {
        // A root inside another -- a Debian gcc searches
        // `/usr/include/x86_64-linux-gnu` and `/usr/include` -- is already
        // covered by the outer root's rule, and a second rule over the same
        // files is one PARC refuses as ambiguous. It stays an include root;
        // only its identity comes from the outer one. A repeated root is the
        // same case.
        let covered = system_roots.iter().enumerate().any(|(other, outer)| {
            other != index && directory.starts_with(outer) && (directory != outer || other < index)
        });
        if covered {
            continue;
        }
        // Numbered rather than named after the directory: a logical path is
        // recorded in the manifest, and a store path would make the identity
        // machine-specific.
        rules.push(PathMappingRule::try_new(
            directory,
            format!("system{index}"),
        )?);
    }
    // A root may reach files through a symlinked subdirectory whose real
    // path is elsewhere -- Nix's glibc reaches the kernel's `<linux/*.h>`
    // that way -- and PARC identifies a file by its real path. Each such
    // target gets a mapping rule of its own, and only that: it is not an
    // include root, or `<limits.h>` would find `linux/limits.h`. A target
    // already under some root is covered, and a second rule for it would
    // make PARC refuse the mapping as ambiguous.
    let mut mapped: Vec<PathBuf> = system_roots.clone();
    for (index, directory) in system_roots.iter().enumerate() {
        for target in symlinked_subdirectories(directory) {
            if mapped.iter().any(|known| target.starts_with(known)) {
                continue;
            }
            let name = target
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_default();
            rules.push(PathMappingRule::try_new(
                &target,
                format!("system{index}-{name}"),
            )?);
            mapped.push(target);
        }
    }
    let mapping = PathMapping::try_new(rules)?;
    let mut config = ScanConfig::new(target.clone(), mapping, PreprocessorMode::Builtin)?
        .entry_header(entry_header);
    if umbrella_root.is_some() {
        config = config.include_dir(root.clone());
    }

    // Include roots are canonicalized before they reach PARC, and a
    // package-relative one must stay inside the package. A `../..` root or a
    // symlink pointing out of the tree would make the accepted surface depend
    // on files outside the package -- which the fingerprint does not cover, so
    // two machines would silently bind different headers.
    for include in &search.include_roots {
        config = config.include_dir(canonical_include_root(&root, include)?);
    }
    // System roots are deliberately *not* required to be inside the package:
    // an SDK lives elsewhere by definition. They are still canonicalized, so
    // the recorded identity is a real path rather than whatever was typed.
    for directory in system_roots {
        config = config.system_include_dir(directory);
    }
    for define in &search.defines {
        // `NAME=VALUE` or a bare `NAME`. Splitting here rather than in the
        // build surface keeps the C spelling the author already knows.
        match define.split_once('=') {
            Some((name, value)) => config = config.define(name, Some(value.to_string())),
            None => config = config.define(define.as_str(), None),
        }
    }
    if let Some(sysroot) = &search.sysroot {
        config = config.with_external_sysroot(canonical_directory(Path::new(sysroot))?);
    }

    let report = scan_headers(&config)?;

    let mut loader_decls = Vec::new();
    let loader_ctx = if loader_symbols.is_empty() {
        LoaderTypeContext::default()
    } else {
        collect_loader_type_context(report.package())
    };

    let selection = match wanted {
        Some(wanted) => {
            let mut roots = Vec::new();
            let mut reachability_roots = Vec::new();
            let mut unsupported = Vec::new();
            let mut matched_loaders = BTreeSet::new();
            for declaration in report.package().declarations() {
                let Some(name) = declaration.name.as_ref() else {
                    continue;
                };
                if !wanted.contains(&name.original) {
                    continue;
                }
                if !declaration.support.is_supported() {
                    unsupported.push(unsupported_declaration(
                        &name.original,
                        &declaration.support,
                        declaration.occurrences.first().map(|entry| entry.range),
                        report.package().files(),
                    ));
                    continue;
                }
                if loader_symbols.contains(&name.original) {
                    if let SourceDeclarationKind::Function(function) = &declaration.kind {
                        matched_loaders.insert(name.original.clone());
                        reachability_roots.push(declaration.id);
                        loader_decls.push(LoaderFunctionDecl {
                            symbol: name.original.clone(),
                            return_type: function.return_type.clone(),
                            parameters: function
                                .parameters
                                .iter()
                                .map(|p| LoaderParameter {
                                    name: p.name.as_ref().map(|n| n.original.clone()),
                                    ty: p.ty.clone(),
                                })
                                .collect(),
                            variadic: matches!(
                                function.prototype,
                                FunctionPrototype::Prototyped { variadic: true }
                            ),
                            calling_convention: function.calling_convention.clone(),
                            occurrences: declaration.occurrences.clone(),
                        });
                        continue;
                    }
                }
                roots.push(declaration.id);
                reachability_roots.push(declaration.id);
            }
            // Fallback for Khronos-style headers (`PFNEGLCREATEIMAGEKHRPROC`) when prototypes are hidden.
            for symbol in loader_symbols {
                if !wanted.contains(symbol) || matched_loaders.contains(symbol) {
                    continue;
                }
                let pfn_name = format!("PFN{}PROC", symbol.to_ascii_uppercase());
                if let Some((decl_id, decl)) =
                    extract_pfn_loader_decl(report.package(), &loader_ctx, symbol, &pfn_name)
                {
                    matched_loaders.insert(symbol.clone());
                    reachability_roots.push(decl_id);
                    loader_decls.push(decl);
                }
            }
            if !unsupported.is_empty() {
                unsupported.sort_by(|left, right| left.name.cmp(&right.name));
                return Err(InteropSourceError::UnsupportedSelection(unsupported));
            }
            if roots.is_empty() {
                return Err(InteropSourceError::NothingSelected {
                    symbols: wanted.iter().map(ToString::to_string).collect(),
                    reasons: scan_reasons(report.package()),
                });
            }
            let package = report.package();
            for name in readable_records {
                let Some(record_id) = readable_record(package, name) else {
                    continue;
                };
                let Some(declaration) = package.declaration(record_id) else {
                    continue;
                };
                let SourceDeclarationKind::Record(record) = &declaration.kind else {
                    continue;
                };
                if record.completeness == RecordCompleteness::Complete
                    && declaration.support.is_supported()
                {
                    if !roots.contains(&declaration.id) {
                        roots.push(declaration.id);
                    }
                    if !reachability_roots.contains(&declaration.id) {
                        reachability_roots.push(declaration.id);
                    }
                }
            }
            for _ in 0..2 {
                let reachable = report
                    .package()
                    .retain(&selection_of(&reachability_roots)?)
                    .map_err(|error| selection_problem(error.to_string()))?;
                let mut added = false;
                for declaration in reachable.declarations() {
                    match &declaration.kind {
                        SourceDeclarationKind::Record(record) => {
                            let is_handle = declaration
                                .name
                                .as_ref()
                                .is_some_and(|name| opaque_handles.contains(&name.normalized));
                            if record.completeness != RecordCompleteness::Complete
                                || is_handle
                                || !declaration.support.is_supported()
                                || roots.contains(&declaration.id)
                            {
                                continue;
                            }
                            roots.push(declaration.id);
                            if !reachability_roots.contains(&declaration.id) {
                                reachability_roots.push(declaration.id);
                            }
                            added = true;
                        }
                        SourceDeclarationKind::Enum(_) => {
                            if declaration.support.is_supported()
                                && !roots.contains(&declaration.id)
                            {
                                roots.push(declaration.id);
                                if !reachability_roots.contains(&declaration.id) {
                                    reachability_roots.push(declaration.id);
                                }
                                added = true;
                            }
                        }
                        _ => {}
                    }
                }
                if !added {
                    break;
                }
            }
            // Every typedef naming a selected record joins too, spelled by a
            // routine or not: a program names the record the way the header's
            // own users do, and `typedef struct point_s point_t` is that name.
            let aliases: BTreeMap<_, _> = report
                .package()
                .declarations()
                .iter()
                .filter_map(|declaration| match &declaration.kind {
                    SourceDeclarationKind::TypeAlias(alias)
                        if declaration.support.is_supported() =>
                    {
                        Some((declaration.id, &alias.target))
                    }
                    _ => None,
                })
                .collect();
            let selected: BTreeSet<_> = roots.iter().copied().collect();
            for (&alias, &target) in &aliases {
                let mut current = target;
                for _ in 0..=aliases.len() {
                    if current.qualifiers != TypeQualifiers::NONE {
                        break;
                    }
                    match &current.kind {
                        CTypeKind::RecordRef(record) => {
                            if selected.contains(record) && !roots.contains(&alias) {
                                roots.push(alias);
                            }
                            break;
                        }
                        CTypeKind::AliasRef(next) => match aliases.get(next) {
                            Some(&next) => current = next,
                            None => break,
                        },
                        _ => break,
                    }
                }
            }
            selection_of(&roots)?
        }
        None => {
            let unsupported_declarations = report
                .package()
                .declarations()
                .iter()
                .filter(|declaration| !declaration.support.is_supported())
                .count();
            let unsupported_macros = report
                .package()
                .macros()
                .iter()
                .filter(|macro_item| !macro_item.support.is_supported())
                .count();
            if unsupported_declarations != 0 || unsupported_macros != 0 {
                return Err(InteropSourceError::UnsupportedSource {
                    declarations: unsupported_declarations,
                    macros: unsupported_macros,
                });
            }
            Selection::all_supported()
        }
    };

    let files = report.package().files().to_vec();
    // A blocker names a declaration by id, which no author can read. Captured
    // before the package is consumed so the report can say which one.
    let named: BTreeMap<_, _> = report
        .package()
        .declarations()
        .iter()
        .map(|declaration| {
            let name = declaration
                .name
                .as_ref()
                .map(|name| name.original.clone())
                .unwrap_or_else(|| "<anonymous>".to_string());
            let origin = declaration
                .occurrences
                .first()
                .and_then(|entry| render_origin(entry.range, &files));
            (declaration.id, (name, origin))
        })
        .collect();

    let complete = report.into_complete(&selection).map_err(|error| {
        // Resolved here, because `Display` has no file table and a range
        // without one is a byte offset into a header nobody can find.
        let mut located = Vec::new();
        for blocker in error.blockers() {
            let (text, id) = match blocker {
                CompletionBlocker::PackageIncomplete { reasons } => {
                    for reason in reasons {
                        let origin = reason
                            .range
                            .and_then(|range| render_origin(range, &files))
                            .unwrap_or_else(|| "<no location>".to_string());
                        located.push(format!("[{}] {} at {origin}", reason.code, reason.message));
                    }
                    continue;
                }
                CompletionBlocker::MissingDeclaration { id } => (
                    "a needed declaration did not survive the scan".to_string(),
                    id,
                ),
                CompletionBlocker::Unsupported { id, path, reason } => {
                    (format!("{reason} (at {path})"), id)
                }
                CompletionBlocker::IncompleteRecord { id } => (
                    "a complete definition is required, and this record has none".to_string(),
                    id,
                ),
                CompletionBlocker::OpaqueRootIsNotRecord { id } => {
                    ("an opaque selection root must be a record".to_string(), id)
                }
            };
            let (name, origin) = named
                .get(id)
                .cloned()
                .unwrap_or_else(|| (id.to_string(), None));
            let origin = origin.unwrap_or_else(|| "<no location>".to_string());
            located.push(format!("`{name}`: {text} at {origin}"));
        }
        located.sort();
        located.dedup();
        InteropSourceError::Incomplete { error, located }
    })?;
    Ok((complete, loader_decls, loader_ctx))
}

fn collect_loader_type_context(package: &parc::contract::SourcePackage) -> LoaderTypeContext {
    let mut ctx = LoaderTypeContext {
        files: package.files().to_vec(),
        ..LoaderTypeContext::default()
    };
    for declaration in package.declarations() {
        match &declaration.kind {
            SourceDeclarationKind::TypeAlias(alias) if declaration.support.is_supported() => {
                ctx.aliases.insert(declaration.id, alias.target.clone());
                if let Some(name) = declaration.name.as_ref() {
                    ctx.alias_names
                        .insert(name.original.clone(), alias.target.clone());
                }
            }
            SourceDeclarationKind::Record(_) => {
                if let Some(name) = declaration.name.as_ref() {
                    ctx.record_names
                        .insert(declaration.id, name.original.clone());
                }
            }
            SourceDeclarationKind::Enum(_) => {
                if let Some(name) = declaration.name.as_ref() {
                    ctx.enum_names.insert(declaration.id, name.original.clone());
                }
            }
            _ => {}
        }
    }
    ctx
}

fn extract_pfn_loader_decl(
    package: &parc::contract::SourcePackage,
    ctx: &LoaderTypeContext,
    symbol: &str,
    pfn_name: &str,
) -> Option<(DeclarationId, LoaderFunctionDecl)> {
    let declaration = package.declarations().iter().find(|decl| {
        decl.support.is_supported()
            && decl
                .name
                .as_ref()
                .is_some_and(|name| name.original == pfn_name)
            && matches!(decl.kind, SourceDeclarationKind::TypeAlias(_))
    })?;
    let SourceDeclarationKind::TypeAlias(alias) = &declaration.kind else {
        return None;
    };
    let mut current = &alias.target;
    for _ in 0..=ctx.aliases.len() {
        match &current.kind {
            CTypeKind::AliasRef(next) => current = ctx.aliases.get(next)?,
            CTypeKind::Pointer(inner) => {
                let mut target = inner.as_ref();
                for _ in 0..=ctx.aliases.len() {
                    match &target.kind {
                        CTypeKind::AliasRef(next) => target = ctx.aliases.get(next)?,
                        CTypeKind::Function(fn_ty) => {
                            return Some((
                                declaration.id,
                                LoaderFunctionDecl {
                                    symbol: symbol.to_string(),
                                    return_type: (*fn_ty.return_type).clone(),
                                    parameters: fn_ty
                                        .parameters
                                        .iter()
                                        .map(|p| LoaderParameter {
                                            name: p.name.clone(),
                                            ty: p.ty.clone(),
                                        })
                                        .collect(),
                                    variadic: matches!(
                                        fn_ty.prototype,
                                        FunctionPrototype::Prototyped { variadic: true }
                                    ),
                                    calling_convention: fn_ty.calling_convention.clone(),
                                    occurrences: declaration.occurrences.clone(),
                                },
                            ));
                        }
                        _ => return None,
                    }
                }
                return None;
            }
            _ => return None,
        }
    }
    None
}

/// Where the C preprocessor is allowed to look, and what it starts with.
///
/// Every field is stated by the build declaration; none is discovered from the
/// environment. Section 4.13 disables ambient `CPATH`, SDK, and sysroot
/// discovery in reproducible mode, so an include root that is not written down
/// is one the scan does not have.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HeaderSearch {
    /// Quoted-include roots, package-relative or absolute. Must resolve inside
    /// the package.
    pub include_roots: Vec<String>,
    /// Angled-include roots. May live outside the package: an SDK does.
    pub system_include_roots: Vec<String>,
    /// `NAME` or `NAME=VALUE`, in declaration order.
    pub defines: Vec<String>,
    /// An external sysroot, when the provider was built against one.
    pub sysroot: Option<String>,
    /// Additional headers scanned alongside the primary header via an umbrella unit.
    pub extra_headers: Vec<PathBuf>,
}

impl HeaderSearch {
    /// Add the C compiler's own include roots and predefined macros.
    ///
    /// Real system headers cannot be read without the predefines: `stdint.h`
    /// is written against `__INT8_TYPE__` and some four hundred others, and
    /// nothing else supplies them, so without this every typedef in it fails
    /// and the declarations depending on them vanish.
    ///
    /// They are *expanded into the explicit inputs* rather than turned into a
    /// scan mode. §4.13's rule that the inputs are what the author wrote still
    /// holds, the manifest records every root and macro, and the fingerprint
    /// covers them -- so a machine whose compiler disagrees produces a visibly
    /// different identity rather than the same one over different headers.
    ///
    /// The author's own roots and defines keep their place at the front: a
    /// `--define` that contradicts a predefine is written last and wins.
    ///
    /// Shared by `tool bind c` and the build graph so the two cannot drift into
    /// reading the same compiler differently.
    pub fn extend_from_compiler(&mut self, compiler: &Path) -> Result<(), InteropSourceError> {
        let cache_key = compiler_probe_cache_key(compiler);
        if let Some(key) = cache_key.as_ref() {
            if let Ok(guard) = compiler_defaults_cache().lock() {
                if let Some((roots, defines)) = guard.get(key) {
                    self.system_include_roots.extend(roots.iter().cloned());
                    self.defines.extend(defines.iter().cloned());
                    return Ok(());
                }
            }
            if let Some((roots, defines)) = load_compiler_defaults_disk_cache(key) {
                if let Ok(mut guard) = compiler_defaults_cache().lock() {
                    guard.insert(key.clone(), (roots.clone(), defines.clone()));
                }
                self.system_include_roots.extend(roots);
                self.defines.extend(defines);
                return Ok(());
            }
        }
        // `-E -Wp,-v` prints the angled search list between two banners.
        let listing = ask_compiler(compiler, &["-E", "-Wp,-v", "-"])?;
        let mut roots = Vec::new();
        let mut inside = false;
        for line in listing.lines() {
            if line.starts_with("#include <...>") {
                inside = true;
                continue;
            }
            if line.starts_with("End of search list") {
                break;
            }
            if inside {
                let root = line.trim();
                if !root.is_empty() && Path::new(root).is_dir() {
                    roots.push(root.to_string());
                }
            }
        }
        if roots.is_empty() {
            return Err(InteropSourceError::CompilerReportedNoRoots {
                compiler: compiler.to_path_buf(),
            });
        }

        let mut defines = Vec::new();
        for line in ask_compiler(compiler, &["-dM", "-E", "-"])?.lines() {
            let Some(rest) = line.strip_prefix("#define ") else {
                continue;
            };
            let (name, body) = rest.split_once(' ').unwrap_or((rest, ""));
            // A function-like predefine cannot be spelled `NAME=VALUE`, and the
            // handful that exist all paste tokens, which a scan refuses per
            // macro anyway. Skipped rather than mangled into a different macro.
            if name.contains('(') {
                continue;
            }
            defines.push(if body.is_empty() {
                name.to_string()
            } else {
                format!("{name}={body}")
            });
        }
        if let Some(key) = cache_key {
            store_compiler_defaults_disk_cache(&key, &roots, &defines);
            if let Ok(mut guard) = compiler_defaults_cache().lock() {
                guard.insert(key, (roots.clone(), defines.clone()));
            }
        }
        self.system_include_roots.extend(roots);
        self.defines.extend(defines);
        Ok(())
    }
}

type CompilerProbeKey = (PathBuf, u64, std::time::SystemTime);
type CompilerDefaultsMap = std::collections::HashMap<CompilerProbeKey, (Vec<String>, Vec<String>)>;

fn compiler_defaults_cache() -> &'static std::sync::Mutex<CompilerDefaultsMap> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<CompilerDefaultsMap>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn compiler_defaults_disk_cache_path(key: &CompilerProbeKey) -> Option<PathBuf> {
    let dir = crate::pkg_config::probe_cache_dir()?;
    let mtime_ns = key
        .2
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or_default();
    let mut material = Vec::new();
    material.extend_from_slice(b"compiler_defaults_v1\0");
    material.extend_from_slice(key.0.as_os_str().as_encoded_bytes());
    material.push(0);
    material.extend_from_slice(&key.1.to_le_bytes());
    material.extend_from_slice(&mtime_ns.to_le_bytes());
    let hex = fol_abi::format_sha256_hex(&fol_abi::sha256(&material));
    Some(dir.join(format!("cdef_{}.txt", &hex[..32])))
}

fn load_compiler_defaults_disk_cache(key: &CompilerProbeKey) -> Option<(Vec<String>, Vec<String>)> {
    let path = compiler_defaults_disk_cache_path(key)?;
    let text = std::fs::read_to_string(&path).ok()?;
    let mut lines = text.lines();
    let root_count: usize = lines.next()?.parse().ok()?;
    let mut roots = Vec::with_capacity(root_count);
    for _ in 0..root_count {
        let root = lines.next()?;
        if !Path::new(root).is_dir() {
            return None;
        }
        roots.push(root.to_string());
    }
    let defines: Vec<String> = lines.map(ToString::to_string).collect();
    if roots.is_empty() {
        return None;
    }
    Some((roots, defines))
}

fn store_compiler_defaults_disk_cache(
    key: &CompilerProbeKey,
    roots: &[String],
    defines: &[String],
) {
    let Some(path) = compiler_defaults_disk_cache_path(key) else {
        return;
    };
    let mut out = String::new();
    out.push_str(&roots.len().to_string());
    out.push('\n');
    for r in roots {
        if r.contains('\n') {
            return;
        }
        out.push_str(r);
        out.push('\n');
    }
    for d in defines {
        if d.contains('\n') {
            return;
        }
        out.push_str(d);
        out.push('\n');
    }
    crate::pkg_config::write_probe_cache_atomic(&path, out.as_bytes());
}

fn compiler_probe_cache_key(compiler: &Path) -> Option<CompilerProbeKey> {
    let canonical = std::fs::canonicalize(compiler).ok()?;
    let meta = std::fs::metadata(&canonical).ok()?;
    let modified = meta.modified().ok()?;
    Some((canonical, meta.len(), modified))
}

/// Ask the C compiler about itself, with an empty translation unit on stdin.
fn ask_compiler(compiler: &Path, args: &[&str]) -> Result<String, InteropSourceError> {
    let output = std::process::Command::new(compiler)
        .args(args)
        .stdin(std::process::Stdio::null())
        .output()
        .map_err(|source| InteropSourceError::Io {
            operation: "run the C compiler for its own defaults",
            path: compiler.to_path_buf(),
            source,
        })?;
    // A failing compiler prints nothing useful, and reading that as "no
    // predefines, no search roots" would scan the header against a target
    // the compiler never described.
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first_line = stderr.lines().next().unwrap_or("").trim();
        return Err(InteropSourceError::Io {
            operation: "run the C compiler for its own defaults",
            path: compiler.to_path_buf(),
            source: std::io::Error::other(format!("{}: {first_line}", output.status)),
        });
    }
    // The search list goes to stderr and the macros to stdout, so both streams
    // are kept rather than one chosen.
    Ok(format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    ))
}

/// One declaration the C front end could not model, with what it said about it.
///
/// PARC reports a stable code, a reason, and a source range per declaration.
/// Reducing that to a name -- which is what this used to do -- makes the author
/// go back to the header and guess which part of it was the problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnsupportedDeclaration {
    pub name: String,
    /// PARC's stable code, when it gave one.
    pub code: Option<String>,
    /// PARC's own words for why.
    pub reason: Option<String>,
    /// `header.h:12:5`, when the declaration has an occurrence.
    pub origin: Option<String>,
}

impl std::fmt::Display for UnsupportedDeclaration {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "'{}'", self.name)?;
        if let Some(origin) = &self.origin {
            write!(formatter, " at {origin}")?;
        }
        match (&self.code, &self.reason) {
            (Some(code), Some(reason)) => write!(formatter, ": [{code}] {reason}"),
            (Some(code), None) => write!(formatter, ": [{code}]"),
            (None, Some(reason)) => write!(formatter, ": {reason}"),
            (None, None) => Ok(()),
        }
    }
}

#[derive(Debug)]
pub enum InteropSourceError {
    InvalidPackageRoot(PathBuf),
    InvalidHeader(PathBuf),
    HeaderOutsidePackage {
        root: PathBuf,
        header: PathBuf,
    },
    /// An include root that resolves outside the package.
    ///
    /// Rejected rather than followed: the build fingerprint covers the package,
    /// so a root reaching outside it would let the accepted surface change
    /// without the fingerprint moving.
    IncludeRootOutsidePackage {
        root: PathBuf,
        include: PathBuf,
    },
    UnsupportedSource {
        declarations: usize,
        macros: usize,
    },
    /// A declaration the overlay *asked for* that PARC could not model.
    UnsupportedSelection(Vec<UnsupportedDeclaration>),
    /// The overlay named symbols, but the header declares none of them.
    NothingSelected {
        symbols: Vec<String>,
        /// Why the scan could not model what it read, if it said.
        reasons: Vec<String>,
    },
    /// The compiler was asked for its own include roots and named none.
    CompilerReportedNoRoots {
        compiler: PathBuf,
    },
    Io {
        operation: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    PathMapping(PathMappingError),
    Configuration(ScanConfigError),
    Scan(ScanError),
    Incomplete {
        error: IncompleteSource,
        /// Each blocking diagnostic with the header line it came from.
        located: Vec<String>,
    },
}

impl std::fmt::Display for InteropSourceError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidPackageRoot(path) => write!(
                formatter,
                "interop package root must be an absolute directory: {}",
                path.display()
            ),
            Self::InvalidHeader(path) => write!(
                formatter,
                "interop header must be an absolute regular file: {}",
                path.display()
            ),
            Self::HeaderOutsidePackage { root, header } => write!(
                formatter,
                "interop header {} escapes package root {}",
                header.display(),
                root.display()
            ),
            Self::IncludeRootOutsidePackage { root, include } => write!(
                formatter,
                "include root {} resolves outside package root {}; a root reaching outside the \
                 package would let the accepted C surface change without the build fingerprint \
                 moving, so it is refused rather than followed",
                include.display(),
                root.display()
            ),
            Self::UnsupportedSource {
                declarations,
                macros,
            } => write!(
                formatter,
                "PARC source contains {declarations} unsupported declaration(s) and {macros} unsupported macro(s)"
            ),
            Self::UnsupportedSelection(rejected) => write!(
                formatter,
                "the annotation overlay selects {} declaration(s) the C front end could not \
                 model: {}",
                rejected.len(),
                rejected
                    .iter()
                    .map(|entry| entry.to_string())
                    .collect::<Vec<_>>()
                    .join("; ")
            ),
            Self::CompilerReportedNoRoots { compiler } => write!(
                formatter,
                "{} reported no system include roots, so there is nothing to read the host's headers from",
                compiler.display()
            ),
            Self::NothingSelected { symbols, reasons } => {
                write!(
                    formatter,
                    "the header declares none of the routines the import selects: '{}'",
                    symbols.join("', '")
                )?;
                for reason in reasons {
                    write!(formatter, "\n  - {reason}")?;
                }
                Ok(())
            }
            Self::Io {
                operation,
                path,
                source,
            } => write!(formatter, "could not {operation} {}: {source}", path.display()),
            Self::PathMapping(error) => write!(formatter, "invalid PARC path mapping: {error}"),
            Self::Configuration(error) => write!(formatter, "invalid PARC scan config: {error}"),
            Self::Scan(error) => write!(formatter, "PARC source scan failed: {error}"),
            // The blockers, not just how many. PARC's own message is a count,
            // and a count sends a reader to search a 96,000-line header by
            // hand. Each blocker names the declaration and the reason.
            // The blocking diagnostics, each at the line it came from. PARC's
            // own message is a count, and a count sends a reader to search a
            // 96,000-line header by hand.
            Self::Incomplete { error, located } => {
                write!(formatter, "PARC source is incomplete: {error}")?;
                for line in located {
                    write!(formatter, "\n  - {line}")?;
                }
                Ok(())
            }
        }
    }
}

impl std::error::Error for InteropSourceError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::PathMapping(error) => Some(error),
            Self::Configuration(error) => Some(error),
            Self::Scan(error) => Some(error),
            Self::Incomplete { error, .. } => Some(error),
            Self::InvalidPackageRoot(_)
            | Self::InvalidHeader(_)
            | Self::HeaderOutsidePackage { .. }
            | Self::IncludeRootOutsidePackage { .. }
            | Self::UnsupportedSource { .. }
            | Self::UnsupportedSelection(_)
            | Self::CompilerReportedNoRoots { .. }
            | Self::NothingSelected { .. } => None,
        }
    }
}

impl From<PathMappingError> for InteropSourceError {
    fn from(error: PathMappingError) -> Self {
        Self::PathMapping(error)
    }
}

impl From<ScanConfigError> for InteropSourceError {
    fn from(error: ScanConfigError) -> Self {
        Self::Configuration(error)
    }
}

impl From<ScanError> for InteropSourceError {
    fn from(error: ScanError) -> Self {
        Self::Scan(error)
    }
}

/// Canonicalize one quoted-include root and prove it stays in the package.
///
/// A relative root is resolved against the package, which is what an author
/// writing `native/include` means. Canonicalization happens before the
/// containment check on purpose: `native/../..` and a symlink out of the tree
/// both look package-relative until they are resolved.
fn canonical_include_root(root: &Path, include: &str) -> Result<PathBuf, InteropSourceError> {
    let candidate = Path::new(include);
    let absolute = if candidate.is_absolute() {
        candidate.to_owned()
    } else {
        root.join(candidate)
    };
    let canonical = canonical_directory(&absolute)?;
    if !canonical.starts_with(root) {
        return Err(InteropSourceError::IncludeRootOutsidePackage {
            root: root.to_owned(),
            include: canonical,
        });
    }
    Ok(canonical)
}

/// A declared path against the package root, or as given when absolute.
pub(crate) fn resolve_against(root: &Path, declared: &str) -> PathBuf {
    let candidate = Path::new(declared);
    if candidate.is_absolute() {
        candidate.to_owned()
    } else {
        root.join(candidate)
    }
}

/// The real paths of a directory's immediate symlinked subdirectories that
/// lie outside it. Unreadable entries are skipped: a root that cannot be
/// listed still works for every file reached directly.
fn symlinked_subdirectories(directory: &Path) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return Vec::new();
    };
    let mut targets = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_symlink() {
            continue;
        }
        let Ok(target) = std::fs::canonicalize(&path) else {
            continue;
        };
        if target.is_dir() && !target.starts_with(directory) {
            targets.push(target);
        }
    }
    targets.sort();
    targets
}

pub(crate) fn canonical_directory(path: &Path) -> Result<PathBuf, InteropSourceError> {
    if !path.is_absolute() {
        return Err(InteropSourceError::InvalidPackageRoot(path.to_owned()));
    }
    let canonical = std::fs::canonicalize(path).map_err(|source| InteropSourceError::Io {
        operation: "canonicalize package root",
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(InteropSourceError::InvalidPackageRoot(canonical));
    }
    Ok(canonical)
}

pub(crate) fn canonical_file(path: &Path) -> Result<PathBuf, InteropSourceError> {
    if !path.is_absolute() {
        return Err(InteropSourceError::InvalidHeader(path.to_owned()));
    }
    let canonical = std::fs::canonicalize(path).map_err(|source| InteropSourceError::Io {
        operation: "canonicalize header",
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_file() {
        return Err(InteropSourceError::InvalidHeader(canonical));
    }
    Ok(canonical)
}

/// A native dependency as the caller spelled it: checked to be a file, but not
/// canonicalized. The spelled name is what satisfies a `DT_NEEDED` naming a
/// symlink (`libvulkan.so`); the resolver canonicalizes for identity itself.
pub(crate) fn named_file(path: &Path) -> Result<PathBuf, InteropSourceError> {
    canonical_file(path)?;
    Ok(path.to_owned())
}

/// Everything the scan recorded that kept the package from being complete,
/// each with the header line it came from.
/// The record a readable domain names: its tag, or a typedef of it through at
/// most one pointer (`typedef struct FT_FaceRec_ *FT_Face`).
fn readable_record(
    package: &parc::contract::SourcePackage,
    name: &str,
) -> Option<parc::contract::DeclarationId> {
    let named = package.declarations().iter().find(|declaration| {
        declaration
            .name
            .as_ref()
            .is_some_and(|candidate| candidate.normalized == name)
            && matches!(
                declaration.kind,
                SourceDeclarationKind::Record(_) | SourceDeclarationKind::TypeAlias(_)
            )
    })?;
    let mut current = match &named.kind {
        SourceDeclarationKind::Record(_) => return Some(named.id),
        SourceDeclarationKind::TypeAlias(alias) => &alias.target,
        _ => return None,
    };
    let mut pointer_seen = false;
    for _ in 0..=package.declarations().len() {
        match &current.kind {
            CTypeKind::RecordRef(record) => return Some(*record),
            CTypeKind::Pointer(target) if !pointer_seen => {
                pointer_seen = true;
                current = target;
            }
            CTypeKind::AliasRef(next) => match &package.declaration(*next)?.kind {
                SourceDeclarationKind::TypeAlias(alias) => current = &alias.target,
                _ => return None,
            },
            _ => return None,
        }
    }
    None
}

fn scan_reasons(package: &parc::contract::SourcePackage) -> Vec<String> {
    let mut reasons: Vec<_> = package
        .diagnostics()
        .iter()
        .filter(|diagnostic| {
            diagnostic.completeness_impact
                != parc::contract::DiagnosticCompletenessImpact::Informational
                && !diagnostic.message.starts_with("macro ")
        })
        .map(|diagnostic| {
            let origin = diagnostic
                .range
                .and_then(|range| render_origin(range, package.files()))
                .unwrap_or_else(|| "<no location>".to_string());
            format!("[{}] {} at {origin}", diagnostic.code, diagnostic.message)
        })
        .collect();
    reasons.sort();
    reasons.dedup();
    reasons
}

/// A problem with the selection itself rather than with one declaration.
fn selection_problem(reason: String) -> InteropSourceError {
    InteropSourceError::UnsupportedSelection(vec![UnsupportedDeclaration {
        name: "<selection>".to_string(),
        code: None,
        reason: Some(reason),
        origin: None,
    }])
}

fn selection_of(roots: &[parc::contract::DeclarationId]) -> Result<Selection, InteropSourceError> {
    Selection::only(roots.to_vec()).map_err(|error| selection_problem(error.to_string()))
}

/// Carry PARC's own account of why a declaration did not model.
///
/// PARC reports a stable code, a reason, and a range per declaration; keeping
/// only the name is what made a rejection say "this header has 3 unsupported
/// declarations" and leave the author to find them.
fn unsupported_declaration(
    name: &str,
    support: &parc::contract::SupportStatus,
    range: Option<parc::contract::SourceRange>,
    files: &[parc::contract::SourceFile],
) -> UnsupportedDeclaration {
    let (code, reason) = match support {
        parc::contract::SupportStatus::Supported => (None, None),
        parc::contract::SupportStatus::Partial { code, reason }
        | parc::contract::SupportStatus::Unsupported { code, reason } => {
            (Some(format!("{code:?}")), Some(reason.clone()))
        }
    };
    UnsupportedDeclaration {
        name: name.to_string(),
        code,
        reason,
        origin: range.and_then(|range| render_origin(range, files)),
    }
}

/// `header.h:12:5` for one range, using the file's own line table.
fn render_origin(
    range: parc::contract::SourceRange,
    files: &[parc::contract::SourceFile],
) -> Option<String> {
    let file = files.iter().find(|file| file.id == range.file)?;
    // `line_starts` is sorted, so the last start at or before the offset is the
    // line the offset falls on.
    let index = file
        .line_starts
        .partition_point(|start| *start <= range.start)
        .saturating_sub(1);
    let line_start = file.line_starts.get(index).copied().unwrap_or(0);
    Some(format!(
        "{}:{}:{}",
        file.logical_path,
        index.saturating_add(1),
        range.start.saturating_sub(line_start).saturating_add(1)
    ))
}

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::Path,
        sync::atomic::{AtomicU64, Ordering},
    };

    use super::UnsupportedDeclaration;
    use super::{scan_complete_header, HeaderSearch, InteropSourceError};

    /// A rejection says which declaration, where, and in PARC's own words.
    ///
    /// The previous shape was a bare name, which left the author to go back to
    /// the header and guess which part of it the C front end objected to.
    #[test]
    fn an_unsupported_declaration_renders_code_reason_and_origin() {
        let full = UnsupportedDeclaration {
            name: "widget_apply".to_string(),
            code: Some("P0412".to_string()),
            reason: Some("a bitfield has no addressable storage".to_string()),
            origin: Some("native/widget.h:14:5".to_string()),
        };
        assert_eq!(
            full.to_string(),
            "'widget_apply' at native/widget.h:14:5: [P0412] a bitfield has no addressable storage"
        );

        // Each part is optional, and the rendering must stay readable without
        // any of them rather than printing empty brackets.
        let bare = UnsupportedDeclaration {
            name: "widget_apply".to_string(),
            code: None,
            reason: None,
            origin: None,
        };
        assert_eq!(bare.to_string(), "'widget_apply'");

        let located = UnsupportedDeclaration {
            name: "widget_apply".to_string(),
            code: None,
            reason: Some("unmodelled".to_string()),
            origin: Some("native/widget.h:14:5".to_string()),
        };
        assert_eq!(
            located.to_string(),
            "'widget_apply' at native/widget.h:14:5: unmodelled"
        );
    }

    /// The whole rejection lists every offending declaration, not a count.
    #[test]
    fn the_selection_rejection_lists_each_declaration() {
        let error = InteropSourceError::UnsupportedSelection(vec![
            UnsupportedDeclaration {
                name: "first".to_string(),
                code: Some("P1".to_string()),
                reason: Some("one".to_string()),
                origin: Some("h.h:1:1".to_string()),
            },
            UnsupportedDeclaration {
                name: "second".to_string(),
                code: Some("P2".to_string()),
                reason: Some("two".to_string()),
                origin: Some("h.h:2:1".to_string()),
            },
        ]);
        let rendered = error.to_string();
        assert!(rendered.contains("selects 2 declaration(s)"), "{rendered}");
        assert!(
            rendered.contains("'first' at h.h:1:1: [P1] one"),
            "{rendered}"
        );
        assert!(
            rendered.contains("'second' at h.h:2:1: [P2] two"),
            "{rendered}"
        );
    }

    #[test]
    fn rejects_relative_paths_before_parc() {
        let error = scan_complete_header(
            Path::new("package"),
            Path::new("package/header.h"),
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &HeaderSearch::default(),
        )
        .unwrap_err();
        assert!(matches!(error, InteropSourceError::InvalidPackageRoot(_)));
    }

    #[test]
    fn rejects_header_outside_package_before_parc() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-source-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let outside = scratch.join("outside.h");
        fs::create_dir_all(&package).unwrap();
        fs::write(&outside, b"int outside(void);\n").unwrap();

        let error = scan_complete_header(
            &package,
            &outside,
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &HeaderSearch::default(),
        )
        .unwrap_err();
        fs::remove_dir_all(&scratch).unwrap();

        assert!(matches!(
            error,
            InteropSourceError::HeaderOutsidePackage { .. }
        ));
    }

    #[cfg(unix)]
    #[test]
    fn rejects_symlinked_header_escape_before_parc() {
        use std::os::unix::fs::symlink;

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-source-link-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let outside = scratch.join("outside.h");
        let linked = package.join("linked.h");
        fs::create_dir_all(&package).unwrap();
        fs::write(&outside, b"int outside(void);\n").unwrap();
        symlink(&outside, &linked).unwrap();

        let error = scan_complete_header(
            &package,
            &linked,
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &HeaderSearch::default(),
        )
        .unwrap_err();
        fs::remove_dir_all(&scratch).unwrap();

        assert!(matches!(
            error,
            InteropSourceError::HeaderOutsidePackage { .. }
        ));
    }

    /// A quoted-include root is canonicalized before the containment check, so
    /// `..` and symlinks cannot walk out of the package.
    #[test]
    fn rejects_include_root_that_escapes_the_package() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-include-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let header = package.join("header.h");
        fs::create_dir_all(package.join("include")).unwrap();
        fs::create_dir_all(scratch.join("outside")).unwrap();
        fs::write(&header, b"int inside(void);\n").unwrap();

        let search = HeaderSearch {
            include_roots: vec!["include/../../outside".to_string()],
            ..HeaderSearch::default()
        };
        let error = scan_complete_header(
            &package,
            &header,
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &search,
        )
        .unwrap_err();
        fs::remove_dir_all(&scratch).unwrap();

        assert!(matches!(
            error,
            InteropSourceError::IncludeRootOutsidePackage { .. }
        ));
    }

    /// An angled-include root is exempt: an SDK legitimately lives outside the
    /// package, so containment must not be applied to it.
    ///
    /// This asserted a *failure* until the mapping bug was fixed -- any
    /// failure other than `IncludeRootOutsidePackage`. The failure it was
    /// actually observing was the bug: a system root had no path-mapping rule,
    /// so the scan died with "outside every configured mapping root". The test
    /// was green for the wrong reason, and its own name said so.
    #[test]
    fn accepts_system_include_root_outside_the_package() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-system-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let sdk = scratch.join("sdk");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(&sdk).unwrap();
        fs::write(package.join("header.h"), b"int inside(void);\n").unwrap();

        let search = HeaderSearch {
            system_include_roots: vec![sdk.display().to_string()],
            ..HeaderSearch::default()
        };
        let scanned = scan_complete_header(
            &package,
            &package.join("header.h"),
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &search,
        );
        fs::remove_dir_all(&scratch).unwrap();

        let scanned = scanned.unwrap_or_else(|error| {
            panic!("a system include root outside the package must be accepted: {error}")
        });
        // The package's own file still has its identity, which is what a
        // mapping rule buys: without one for every readable root, the scan
        // cannot name a file it opens and refuses the whole header.
        assert!(
            scanned
                .source()
                .files()
                .iter()
                .any(|file| file.logical_path == "package/header.h"),
            "the entry header should keep its logical identity"
        );
    }

    /// A system root may reach files through a symlinked subdirectory whose
    /// real path is outside it -- Nix's glibc reaches `<linux/*.h>` that way --
    /// and PARC names a file by its real path. Without a rule for the target
    /// the scan died with "outside every configured mapping root".
    #[test]
    fn accepts_a_system_root_reached_through_a_symlinked_subdirectory() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-symlink-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let sdk = scratch.join("sdk");
        let kernel = scratch.join("kernel").join("linux");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(&sdk).unwrap();
        fs::create_dir_all(&kernel).unwrap();
        fs::write(kernel.join("limits.h"), b"#define PATH_MAX 4096\n").unwrap();
        std::os::unix::fs::symlink(&kernel, sdk.join("linux")).unwrap();
        fs::write(
            package.join("header.h"),
            b"#include <linux/limits.h>\nint inside(void);\n",
        )
        .unwrap();

        let search = HeaderSearch {
            system_include_roots: vec![sdk.display().to_string()],
            ..HeaderSearch::default()
        };
        let scanned = scan_complete_header(
            &package,
            &package.join("header.h"),
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &search,
        );
        fs::remove_dir_all(&scratch).unwrap();

        let scanned = scanned.unwrap_or_else(|error| {
            panic!("a header reached through a symlinked subdirectory should scan: {error}")
        });
        assert!(
            scanned
                .source()
                .files()
                .iter()
                .any(|file| file.logical_path.ends_with("limits.h")),
            "the symlinked header should have a logical identity"
        );
    }

    /// A Debian/Ubuntu gcc searches `/usr/include/x86_64-linux-gnu` before
    /// `/usr/include`, one inside the other. Each got its own mapping rule and
    /// PARC refused the overlap ("path mapping rules overlap"), so a bind with
    /// the distribution compiler never started. The nested root keeps its
    /// place in the search and takes its identity from the outer one.
    #[test]
    fn accepts_a_system_root_nested_inside_another() {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let scratch = std::env::temp_dir().join(format!(
            "fol-interop-nested-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let package = scratch.join("package");
        let usr_include = scratch.join("usr").join("include");
        let multiarch = usr_include.join("x86_64-linux-gnu");
        fs::create_dir_all(&package).unwrap();
        fs::create_dir_all(multiarch.join("bits")).unwrap();
        fs::write(
            multiarch.join("bits").join("width.h"),
            b"#define WIDTH 64\n",
        )
        .unwrap();
        fs::write(usr_include.join("outer.h"), b"#include <bits/width.h>\n").unwrap();
        fs::write(
            package.join("header.h"),
            b"#include <outer.h>\nint inside(int value[WIDTH]);\n",
        )
        .unwrap();

        let search = HeaderSearch {
            system_include_roots: vec![
                multiarch.display().to_string(),
                usr_include.display().to_string(),
                multiarch.display().to_string(),
            ],
            ..HeaderSearch::default()
        };
        let scanned = scan_complete_header(
            &package,
            &package.join("header.h"),
            &crate::toolchain::tests::synthetic_target(),
            None,
            &std::collections::BTreeSet::new(),
            &std::collections::BTreeSet::new(),
            &search,
        );
        fs::remove_dir_all(&scratch).unwrap();

        let scanned = scanned.unwrap_or_else(|error| {
            panic!("a system root nested inside another should scan: {error}")
        });
        assert!(
            scanned
                .source()
                .files()
                .iter()
                .any(|file| file.logical_path == "system1/x86_64-linux-gnu/bits/width.h"),
            "the nested root's header should take the outer root's identity: {:?}",
            scanned
                .source()
                .files()
                .iter()
                .map(|file| &file.logical_path)
                .collect::<Vec<_>>()
        );
    }
}

fn create_private_dir(path: &Path) -> std::io::Result<()> {
    let mut builder = std::fs::DirBuilder::new();
    builder.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.create(path)
}

fn create_exclusive_umbrella_dir(parent: &Path) -> Result<PathBuf, InteropSourceError> {
    static UMBRELLA_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let pid = std::process::id();
    for _ in 0..64 {
        let seq = UMBRELLA_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = parent.join(format!("fol_umbrella_{pid}_{seq}_{nanos:x}"));
        match create_private_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(source) if source.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(source) => {
                return Err(InteropSourceError::Io {
                    operation: "create umbrella header directory",
                    path: dir,
                    source,
                });
            }
        }
    }
    Err(InteropSourceError::Io {
        operation: "create umbrella header directory",
        path: parent.to_path_buf(),
        source: std::io::Error::new(
            std::io::ErrorKind::AlreadyExists,
            "failed to allocate unique umbrella header directory",
        ),
    })
}

#[cfg(test)]
mod compiler_probe_tests {
    use super::ask_compiler;
    use std::path::Path;

    #[test]
    fn a_compiler_that_fails_is_an_error_rather_than_empty_defaults() {
        // `false` exits non-zero and prints nothing, which used to read as a
        // compiler with no predefines and no search roots.
        let error = ask_compiler(Path::new("false"), &[])
            .expect_err("a failing compiler must not yield empty defaults");
        assert!(
            error
                .to_string()
                .contains("run the C compiler for its own defaults"),
            "{error}"
        );
    }

    #[test]
    fn exclusive_umbrella_dir_rejects_collision_and_sets_private_mode() {
        let fixture = fol_testkit::TempFixture::new("fol_umbrella_exclusive");
        std::fs::create_dir_all(fixture.path()).unwrap();

        let existing = fixture.path().join("preexisting");
        std::fs::create_dir(&existing).unwrap();
        let err = super::create_private_dir(&existing).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::AlreadyExists);

        let dir_a = super::create_exclusive_umbrella_dir(fixture.path()).unwrap();
        let dir_b = super::create_exclusive_umbrella_dir(fixture.path()).unwrap();
        assert_ne!(dir_a, dir_b);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&dir_a).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
    }
}
