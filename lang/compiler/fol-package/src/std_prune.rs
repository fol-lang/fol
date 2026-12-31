use crate::{
    parse_package_metadata_from_build, resolve_directory_target, PackageDependencySourceKind,
    PreparedPackage,
};
use fol_parser::ast::AstNode;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

type StdModuleGraph = (BTreeSet<String>, BTreeMap<String, Vec<String>>);

fn cached_std_module_graph(std_root: &Path) -> Option<StdModuleGraph> {
    type CacheMap = Mutex<HashMap<PathBuf, Option<StdModuleGraph>>>;
    static CACHE: OnceLock<CacheMap> = OnceLock::new();
    let cache = CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(hit) = cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .get(std_root)
        .cloned()
    {
        return hit;
    }
    let computed = (|| -> Option<StdModuleGraph> {
        let std_lib_path = std_root.join("lib.fol");
        let std_lib_text = std::fs::read_to_string(&std_lib_path).ok()?;
        let mut known_mods = BTreeSet::new();
        for raw_line in std_lib_text.lines() {
            let line = raw_line.trim();
            if line.is_empty() || line.starts_with("//") {
                continue;
            }
            let rest = line.strip_prefix("use ")?.trim();
            let colon = rest.find(':')?;
            let name = rest[..colon].trim();
            let after_colon = rest[colon + 1..].trim();
            if !after_colon.starts_with("loc") || !after_colon.contains(&format!("\"{name}\"")) {
                return None;
            }
            if !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
                known_mods.insert(name.to_string());
            } else {
                return None;
            }
        }
        if known_mods.is_empty() {
            return None;
        }
        let mut deps: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for module in &known_mods {
            let mut mod_deps = BTreeSet::new();
            let dir = std_root.join(module);
            if let Ok(entries) = std::fs::read_dir(&dir) {
                for entry in entries.flatten() {
                    let path = entry.path();
                    if path.extension().and_then(|e| e.to_str()) != Some("fol") {
                        continue;
                    }
                    let Ok(text) = std::fs::read_to_string(&path) else {
                        continue;
                    };
                    let bytes = text.as_bytes();
                    let mut search_from = 0usize;
                    while let Some(pos) = text[search_from..].find("\"../") {
                        let start = search_from + pos + 4;
                        let mut end = start;
                        while end < bytes.len()
                            && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                        {
                            end += 1;
                        }
                        let dep = &text[start..end];
                        if known_mods.contains(dep) {
                            mod_deps.insert(dep.to_string());
                        }
                        search_from = end.max(start);
                    }
                }
            }
            deps.insert(module.clone(), mod_deps.into_iter().collect());
        }
        Some((known_mods, deps))
    })();
    cache
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(std_root.to_path_buf(), computed.clone());
    computed
}

/// The submodules `std_root/lib.fol` mounts, or `None` when that file cannot
/// be read as a list of module imports.
pub fn std_submodule_names(std_root: &Path) -> Option<BTreeSet<String>> {
    cached_std_module_graph(std_root).map(|(names, _)| names)
}

/// Computes the exact transitive set of bundled `std` submodules referenced by
/// `prepared`, or returns `None` to fall back to loading all of `std`.
pub fn compute_needed_std_submodules(
    package_root: &Path,
    prepared: &PreparedPackage,
    std_root: &Path,
) -> Option<BTreeSet<String>> {
    let mut std_pkg_names: BTreeSet<String> = ["std".to_string(), "standard".to_string()]
        .into_iter()
        .collect();
    let build_path = package_root.join("build.fol");
    if build_path.is_file() {
        let meta = parse_package_metadata_from_build(&build_path).ok()?;
        let has_other_deps = meta.dependencies.iter().any(|dep| {
            !(dep.source_kind == PackageDependencySourceKind::Internal && dep.target == "standard")
        });
        if has_other_deps {
            return None;
        }
        for dep in &meta.dependencies {
            if dep.source_kind == PackageDependencySourceKind::Internal && dep.target == "standard"
            {
                std_pkg_names.insert(dep.alias.clone());
            }
        }
    }

    let (known_mods, std_deps) = cached_std_module_graph(std_root)?;
    let canonical_pkg_root = std::fs::canonicalize(package_root).ok()?;

    let mut std_aliases = BTreeSet::new();
    let mut needed = BTreeSet::new();
    let mut has_loc_import = false;
    for unit in &prepared.syntax.source_units {
        let unit_dir = Path::new(&unit.path).parent().unwrap_or(package_root);
        for item in &unit.items {
            let mut inner = &item.node;
            while let AstNode::Commented { node, .. } = inner {
                inner = node;
            }
            if let AstNode::UseDecl {
                name,
                path_type,
                import_target,
                path_segments,
                ..
            } = inner
            {
                let first_seg = path_segments
                    .first()
                    .map(|s| s.spelling.as_str())
                    .unwrap_or_else(|| import_target.split('/').next().unwrap_or(""));
                let is_loc = matches!(path_type, fol_parser::ast::FolType::Location { .. });
                let is_pkg = matches!(path_type, fol_parser::ast::FolType::Package { .. });
                if is_loc {
                    has_loc_import = true;
                    let target = resolve_directory_target(unit_dir, import_target);
                    let canon = std::fs::canonicalize(&target).ok()?;
                    if !canon.starts_with(&canonical_pkg_root) {
                        return None;
                    }
                }
                if is_pkg && std_pkg_names.contains(first_seg) {
                    if let Some(sub) = path_segments.get(1) {
                        if known_mods.contains(&sub.spelling) {
                            needed.insert(sub.spelling.clone());
                        }
                    } else if let Some(sub) = import_target.split('/').nth(1) {
                        if known_mods.contains(sub) {
                            needed.insert(sub.to_string());
                        }
                    } else {
                        std_aliases.insert(name.clone());
                    }
                }
            }
        }
    }

    if has_loc_import || !std_aliases.is_empty() {
        let mut pkg_fol_files: Vec<PathBuf> = Vec::new();
        let mut dir_queue: VecDeque<PathBuf> = VecDeque::new();
        dir_queue.push_back(canonical_pkg_root.clone());
        while let Some(dir) = dir_queue.pop_front() {
            let Ok(entries) = std::fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                let name = entry.file_name();
                let name_str = name.to_string_lossy();
                if path.is_dir() {
                    if !matches!(name_str.as_ref(), ".fol" | "target" | ".git") {
                        dir_queue.push_back(path);
                    }
                } else if path.extension().and_then(|e| e.to_str()) == Some("fol")
                    && name_str != "build.fol"
                {
                    pkg_fol_files.push(path);
                }
            }
        }
        let mut file_texts: Vec<(PathBuf, String)> = Vec::with_capacity(pkg_fol_files.len());
        for file_path in pkg_fol_files {
            let text = fol_stream::read_source_text(&file_path).ok()?;
            let file_dir = file_path.parent().unwrap_or(&canonical_pkg_root);
            for raw_line in text.lines() {
                let line = raw_line.trim();
                let use_rest = line.strip_prefix("use ").or_else(|| {
                    let after_use = line.strip_prefix("use[")?;
                    let close = after_use.find(']')?;
                    after_use[close + 1..].strip_prefix(' ')
                });
                if let Some(rest) = use_rest {
                    if let Some(colon) = rest.find(':') {
                        let alias = rest[..colon].trim();
                        let rhs = rest[colon + 1..].trim();
                        if rhs.starts_with("loc") {
                            if let Some(q1) = rhs.find('"') {
                                if let Some(q2) = rhs[q1 + 1..].find('"') {
                                    let target_str = &rhs[q1 + 1..q1 + 1 + q2];
                                    let target = resolve_directory_target(file_dir, target_str);
                                    let Ok(canon) = std::fs::canonicalize(&target) else {
                                        return None;
                                    };
                                    if !canon.starts_with(&canonical_pkg_root) {
                                        return None;
                                    }
                                }
                            }
                        } else if rhs.starts_with("pkg") {
                            if let Some(q1) = rhs.find('"') {
                                if let Some(q2) = rhs[q1 + 1..].find('"') {
                                    let target_str = &rhs[q1 + 1..q1 + 1 + q2];
                                    let mut parts = target_str.split('/');
                                    if parts.next().is_some_and(|p| std_pkg_names.contains(p)) {
                                        if let Some(sub) = parts.next() {
                                            if known_mods.contains(sub) {
                                                needed.insert(sub.to_string());
                                            }
                                        } else if !alias.is_empty() {
                                            std_aliases.insert(alias.to_string());
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
            file_texts.push((file_path, text));
        }

        for (_path, text) in &file_texts {
            let bytes = text.as_bytes();
            for alias in &std_aliases {
                let needle = format!("{alias}::");
                let mut search_from = 0usize;
                while let Some(pos) = text[search_from..].find(&needle) {
                    let start = search_from + pos + needle.len();
                    let mut end = start;
                    while end < bytes.len()
                        && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_')
                    {
                        end += 1;
                    }
                    let ident = &text[start..end];
                    if known_mods.contains(ident) {
                        needed.insert(ident.to_string());
                    }
                    search_from = end.max(start);
                }
            }
        }
    }

    if std_aliases.is_empty() && needed.is_empty() {
        return None;
    }

    let mut queue: VecDeque<String> = needed.iter().cloned().collect();
    while let Some(module) = queue.pop_front() {
        if let Some(deps) = std_deps.get(&module) {
            for dep in deps {
                if needed.insert(dep.clone()) {
                    queue.push_back(dep.clone());
                }
            }
        }
    }

    Some(needed)
}
