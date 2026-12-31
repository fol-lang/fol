use crate::{
    DiscoveredRoot, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult, PackageRoot,
    WorkspaceRoot,
};
use fol_package::available_bundled_std_root;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

pub const WORKSPACE_LOCAL_FILE_NAME: &str = "fol.work.local.yaml";

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct FrontendWorkspaceConfig {
    pub members: Vec<PathBuf>,
    pub std_root_override: Option<PathBuf>,
    pub package_store_root_override: Option<PathBuf>,
    pub build_root_override: Option<PathBuf>,
    pub cache_root_override: Option<PathBuf>,
    pub git_cache_root_override: Option<PathBuf>,
    pub install_prefix_override: Option<PathBuf>,
    pub overrides: BTreeMap<String, PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrontendWorkspace {
    pub root: WorkspaceRoot,
    pub members: Vec<PackageRoot>,
    pub std_root_override: Option<PathBuf>,
    pub package_store_root_override: Option<PathBuf>,
    pub build_root: PathBuf,
    pub cache_root: PathBuf,
    pub git_cache_root: PathBuf,
    pub install_prefix: PathBuf,
}

impl FrontendWorkspace {
    pub fn new(root: WorkspaceRoot) -> Self {
        Self {
            root,
            members: Vec::new(),
            std_root_override: None,
            package_store_root_override: None,
            build_root: PathBuf::from("/tmp/demo/.fol/build"),
            cache_root: PathBuf::from("/tmp/demo/.fol/cache"),
            git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
            install_prefix: PathBuf::from("/tmp/demo/.fol/install"),
        }
    }

    pub fn from_config(
        root: WorkspaceRoot,
        config: &FrontendWorkspaceConfig,
    ) -> FrontendResult<Self> {
        Ok(Self {
            members: enumerate_member_packages(&root, &config.members)?,
            std_root_override: config
                .std_root_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path)),
            package_store_root_override: config
                .package_store_root_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path)),
            build_root: config
                .build_root_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path))
                .unwrap_or_else(|| default_build_root(&root.root)),
            cache_root: config
                .cache_root_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path))
                .unwrap_or_else(|| default_cache_root(&root.root)),
            git_cache_root: config
                .git_cache_root_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path))
                .unwrap_or_else(|| git_cache_root_default(&root.root)),
            install_prefix: config
                .install_prefix_override
                .as_ref()
                .map(|path| absolute_member_root(&root.root, path))
                .unwrap_or_else(|| default_install_prefix(&root.root)),
            root,
        })
    }

    pub fn info_summary_lines(&self) -> Vec<String> {
        let mut lines = vec![
            format!("root={}", self.root.root.display()),
            format!("members={}", self.members.len()),
            format!("build_root={}", self.build_root.display()),
            format!("cache_root={}", self.cache_root.display()),
            format!("git_cache_root={}", self.git_cache_root.display()),
            format!("install_prefix={}", self.install_prefix.display()),
        ];

        if let Some(std_root) = &self.std_root_override {
            lines.push(format!("std_root=override:{}", std_root.display()));
        } else if let Some(std_root) = available_bundled_std_root() {
            lines.push(format!("std_root=bundled:{}", std_root.display()));
        }
        if let Some(package_store_root) = &self.package_store_root_override {
            lines.push(format!(
                "package_store_root={}",
                package_store_root.display()
            ));
        }

        lines
    }
}

pub fn load_frontend_workspace(
    discovered: &DiscoveredRoot,
    config: &FrontendConfig,
) -> FrontendResult<FrontendWorkspace> {
    match discovered {
        DiscoveredRoot::Workspace(root) => {
            let workspace_config = load_workspace_config(root)?;
            let mut workspace = FrontendWorkspace::from_config(root.clone(), &workspace_config)?;
            // This is the one place explicit roots (a CLI flag or a FOL_* env
            // var) are merged with what the workspace file declares, and the
            // explicit value wins. Every other site reads the merged workspace,
            // so one rule decides precedence everywhere.
            if let Some(std_root) = &config.std_root_override {
                workspace.std_root_override = Some(std_root.clone());
            }
            if let Some(package_store_root) = &config.package_store_root_override {
                workspace.package_store_root_override = Some(package_store_root.clone());
            }
            if let Some(build_root) = &config.build_root_override {
                workspace.build_root = build_root.clone();
            }
            if let Some(cache_root) = &config.cache_root_override {
                workspace.cache_root = cache_root.clone();
            }
            if let Some(git_cache_root) = &config.git_cache_root_override {
                workspace.git_cache_root = git_cache_root.clone();
            }
            if let Some(install_prefix) = &config.install_prefix_override {
                workspace.install_prefix = install_prefix.clone();
            }
            Ok(workspace)
        }
        DiscoveredRoot::Package(root) => Ok(FrontendWorkspace {
            root: WorkspaceRoot::new(root.root.clone()),
            members: vec![root.clone()],
            std_root_override: config.std_root_override.clone(),
            package_store_root_override: config.package_store_root_override.clone(),
            build_root: config
                .build_root_override
                .clone()
                .unwrap_or_else(|| default_build_root(&root.root)),
            cache_root: config
                .cache_root_override
                .clone()
                .unwrap_or_else(|| default_cache_root(&root.root)),
            git_cache_root: config
                .git_cache_root_override
                .clone()
                .unwrap_or_else(|| git_cache_root_default(&root.root)),
            install_prefix: config
                .install_prefix_override
                .clone()
                .unwrap_or_else(|| default_install_prefix(&root.root)),
        }),
    }
}

pub fn enumerate_member_packages(
    workspace_root: &WorkspaceRoot,
    member_paths: &[PathBuf],
) -> FrontendResult<Vec<PackageRoot>> {
    let mut seen = std::collections::BTreeSet::new();
    let mut members = Vec::new();
    for member in member_paths {
        let absolute = absolute_member_root(&workspace_root.root, member);
        // The same package root listed twice would be built/checked twice
        // (and risk a double emit); collapse duplicates to one member.
        if !seen.insert(absolute.clone()) {
            continue;
        }
        let control_file = absolute.join(crate::PACKAGE_FILE_NAME);
        if !control_file.is_file() {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "workspace member '{}' is missing '{}'",
                    absolute.display(),
                    crate::PACKAGE_FILE_NAME
                ),
            ));
        }
        members.push(PackageRoot::new(absolute));
    }
    Ok(members)
}

pub fn load_workspace_config(
    workspace_root: &WorkspaceRoot,
) -> FrontendResult<FrontendWorkspaceConfig> {
    let mut config = parse_workspace_config_file(&workspace_root.config_file, false)?;
    let local_file = workspace_root.root.join(WORKSPACE_LOCAL_FILE_NAME);
    if local_file.is_file() {
        let local_config = parse_workspace_config_file(&local_file, true)?;
        for (target, path) in local_config.overrides {
            let local_norm = fol_package::normalize_git_repository_identity(&target);
            config.overrides.retain(|existing, _| {
                existing != &target
                    && (local_norm.is_empty()
                        || fol_package::normalize_git_repository_identity(existing) != local_norm)
            });
            config.overrides.insert(target, path);
        }
    }
    Ok(config)
}

/// Returns workspace overrides in precedence order (`fol.work.yaml` then `fol.work.local.yaml`).
pub fn load_workspace_overrides(
    workspace: &FrontendWorkspace,
) -> FrontendResult<Vec<(String, PathBuf)>> {
    let mut ordered = Vec::new();
    if workspace.root.config_file.is_file() {
        let config = parse_workspace_config_file(&workspace.root.config_file, false)?;
        for (target, path) in config.overrides {
            ordered.push((target, absolute_member_root(&workspace.root.root, &path)));
        }
    }
    let local_file = workspace.root.root.join(WORKSPACE_LOCAL_FILE_NAME);
    if local_file.is_file() {
        let local_config = parse_workspace_config_file(&local_file, true)?;
        for (target, path) in local_config.overrides {
            ordered.push((target, absolute_member_root(&workspace.root.root, &path)));
        }
    }
    Ok(ordered)
}

fn strip_unquoted_yaml_comment(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    let mut quote: Option<u8> = None;
    let mut escaped = false;
    for (idx, &b) in bytes.iter().enumerate() {
        if let Some(q) = quote {
            if escaped {
                escaped = false;
            } else if q == b'"' && b == b'\\' {
                escaped = true;
            } else if b == q {
                quote = None;
            }
        } else if b == b'"' || b == b'\'' {
            quote = Some(b);
        } else if b == b'#' && (idx == 0 || bytes[idx - 1].is_ascii_whitespace()) {
            return raw[..idx].trim_end();
        }
    }
    raw.trim_end()
}

fn parse_workspace_override_entry(trimmed: &str) -> Option<(String, String)> {
    let cleaned = strip_unquoted_yaml_comment(trimmed).trim();
    let first = cleaned.as_bytes().first().copied()?;
    if first == b'"' || first == b'\'' {
        let quote = first as char;
        let rest = &cleaned[1..];
        let close = rest.find(quote)?;
        let key = rest[..close].trim().to_string();
        let after = rest[close + 1..].trim_start().strip_prefix(':')?.trim();
        let value = strip_quotes(after).trim().to_string();
        return (!key.is_empty() && !value.is_empty()).then_some((key, value));
    }
    let bytes = cleaned.as_bytes();
    let split_idx = bytes
        .windows(2)
        .position(|w| w[0] == b':' && (w[1] == b' ' || w[1] == b'\t'))?;
    let key = strip_quotes(cleaned[..split_idx].trim()).trim().to_string();
    let value = strip_quotes(cleaned[split_idx + 1..].trim())
        .trim()
        .to_string();
    (!key.is_empty() && !value.is_empty()).then_some((key, value))
}

fn parse_workspace_config_file(
    config_file: &Path,
    local_only: bool,
) -> FrontendResult<FrontendWorkspaceConfig> {
    let raw = std::fs::read_to_string(config_file).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!(
                "could not read workspace config '{}': {}",
                config_file.display(),
                error
            ),
        )
    })?;

    let mut config = FrontendWorkspaceConfig::default();
    let mut in_members = false;
    let mut in_overrides = false;
    let mut declared_members = false;

    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let indented = line.starts_with(' ') || line.starts_with('\t');

        if in_members && trimmed.starts_with('-') {
            let member = trimmed.trim_start_matches('-').trim();
            if member.is_empty() {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "workspace config '{}' has an empty member entry",
                        config_file.display()
                    ),
                ));
            }
            config.members.push(PathBuf::from(strip_quotes(member)));
            continue;
        }

        if in_overrides && indented {
            let Some((target, path)) = parse_workspace_override_entry(trimmed) else {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "workspace config '{}' has invalid override entry '{}'; expected '<target>: <local_path>'",
                        config_file.display(),
                        trimmed
                    ),
                ));
            };
            config.overrides.insert(target, PathBuf::from(path));
            continue;
        }

        in_members = false;
        in_overrides = false;
        let Some((key, value)) = trimmed.split_once(':') else {
            return Err(FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!(
                    "workspace config '{}' must use 'key: value' lines",
                    config_file.display()
                ),
            ));
        };

        let key = key.trim();
        let value = value.trim();

        match key {
            "members" if !local_only => {
                if !value.is_empty() {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "workspace config '{}' must declare members as a list",
                            config_file.display()
                        ),
                    ));
                }
                in_members = true;
                declared_members = true;
            }
            "overrides" => {
                if !value.is_empty() {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!(
                            "workspace config '{}' must declare overrides as a mapping",
                            config_file.display()
                        ),
                    ));
                }
                in_overrides = true;
            }
            "std_root" if !local_only => {
                config.std_root_override = Some(PathBuf::from(strip_quotes(value)))
            }
            "package_store_root" if !local_only => {
                config.package_store_root_override = Some(PathBuf::from(strip_quotes(value)))
            }
            "build_root" if !local_only => {
                config.build_root_override = Some(PathBuf::from(strip_quotes(value)))
            }
            "cache_root" if !local_only => {
                config.cache_root_override = Some(PathBuf::from(strip_quotes(value)))
            }
            "git_cache_root" if !local_only => {
                config.git_cache_root_override = Some(PathBuf::from(strip_quotes(value)))
            }
            "install_prefix" if !local_only => {
                config.install_prefix_override = Some(PathBuf::from(strip_quotes(value)))
            }
            _ => {
                return Err(FrontendError::new(
                    FrontendErrorKind::InvalidInput,
                    format!(
                        "workspace config '{}' has unsupported field '{}'",
                        config_file.display(),
                        key
                    ),
                ))
            }
        }
    }

    if declared_members && config.members.is_empty() {
        return Err(FrontendError::new(
            FrontendErrorKind::InvalidInput,
            format!(
                "workspace config '{}' declares 'members:' but lists none; add at least one member",
                config_file.display()
            ),
        ));
    }

    Ok(config)
}

fn absolute_member_root(workspace_root: &Path, member: &Path) -> PathBuf {
    if member.is_absolute() {
        member.to_path_buf()
    } else {
        workspace_root.join(member)
    }
}

fn default_build_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".fol").join("build")
}

fn default_cache_root(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".fol").join("cache")
}

fn default_git_cache_root(workspace_root: &Path) -> PathBuf {
    default_cache_root(workspace_root).join("git")
}

/// The bare-mirror cache a fetch clones into: FOL_HOME's shared cache when a
/// home exists, so every project and toolchain downloads a repository once;
/// otherwise the project's own.
fn git_cache_root_default(workspace_root: &Path) -> PathBuf {
    fol_package::home_git_cache_root().unwrap_or_else(|| default_git_cache_root(workspace_root))
}

fn default_install_prefix(workspace_root: &Path) -> PathBuf {
    workspace_root.join(".fol/install")
}

fn strip_quotes(raw: &str) -> &str {
    let bytes = raw.as_bytes();
    if bytes.len() >= 2 && bytes.first() == bytes.last() {
        match bytes[0] {
            b'"' | b'\'' => &raw[1..raw.len() - 1],
            _ => raw,
        }
    } else {
        raw
    }
}

#[cfg(test)]
mod tests {
    use super::{
        enumerate_member_packages, load_frontend_workspace, load_workspace_config,
        FrontendWorkspace, FrontendWorkspaceConfig,
    };
    use crate::{DiscoveredRoot, FrontendConfig, PackageRoot, WorkspaceRoot};
    use std::{fs, path::PathBuf};

    #[test]
    fn frontend_workspace_starts_from_a_discovered_workspace_root() {
        let workspace = FrontendWorkspace::new(WorkspaceRoot::new(PathBuf::from("/tmp/demo")));

        assert_eq!(workspace.root.root, PathBuf::from("/tmp/demo"));
        assert_eq!(
            workspace.root.config_file,
            PathBuf::from("/tmp/demo/fol.work.yaml")
        );
        assert!(workspace.members.is_empty());
        assert!(workspace.std_root_override.is_none());
        assert!(workspace.package_store_root_override.is_none());
        assert_eq!(workspace.build_root, PathBuf::from("/tmp/demo/.fol/build"));
        assert_eq!(workspace.cache_root, PathBuf::from("/tmp/demo/.fol/cache"));
        assert_eq!(
            workspace.git_cache_root,
            PathBuf::from("/tmp/demo/.fol/cache/git")
        );
    }

    #[test]
    fn workspace_member_enumeration_loads_declared_package_roots() {
        let root = fol_testkit::TempFixture::new("fol_frontend_members");
        let app = root.join("app");
        let lib = root.join("lib");
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&lib).unwrap();
        fs::write(root.join("fol.work.yaml"), "members:\n  - app\n  - lib\n").unwrap();
        fs::write(
            app.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"app\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();
        fs::write(
            lib.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"lib\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();

        let members = enumerate_member_packages(
            &WorkspaceRoot::new(root.to_path_buf()),
            &[PathBuf::from("app"), PathBuf::from("lib")],
        )
        .unwrap();

        assert_eq!(members.len(), 2);
        assert_eq!(members[0].root, app);
        assert_eq!(members[1].root, lib);

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_member_enumeration_rejects_missing_package_roots() {
        let root = fol_testkit::TempFixture::new("fol_frontend_missing_member");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("fol.work.yaml"), "members:\n  - app\n").unwrap();

        let error = enumerate_member_packages(
            &WorkspaceRoot::new(root.to_path_buf()),
            &[PathBuf::from("app")],
        )
        .unwrap_err();

        assert_eq!(error.kind(), crate::FrontendErrorKind::InvalidInput);
        assert!(error.message().contains("missing 'build.fol'"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_config_loading_extracts_declared_member_paths() {
        let root = fol_testkit::TempFixture::new("fol_frontend_config_members");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("fol.work.yaml"),
            "members:\n  - app\n  - libs/core\n",
        )
        .unwrap();

        let config = load_workspace_config(&WorkspaceRoot::new(root.to_path_buf())).unwrap();

        assert_eq!(
            config,
            FrontendWorkspaceConfig {
                members: vec![PathBuf::from("app"), PathBuf::from("libs/core")],
                ..FrontendWorkspaceConfig::default()
            }
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_config_loading_rejects_inline_members_scalars() {
        let root = fol_testkit::TempFixture::new("fol_frontend_config_invalid");
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("fol.work.yaml"), "members: app\n").unwrap();

        let error = load_workspace_config(&WorkspaceRoot::new(root.to_path_buf())).unwrap_err();

        assert_eq!(error.kind(), crate::FrontendErrorKind::InvalidInput);
        assert!(error.message().contains("must declare members as a list"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_from_config_resolves_std_and_package_store_overrides() {
        let root = fol_testkit::TempFixture::new("fol_frontend_config_overrides");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"app\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();

        let workspace = FrontendWorkspace::from_config(
            WorkspaceRoot::new(root.to_path_buf()),
            &FrontendWorkspaceConfig {
                members: vec![PathBuf::from("app")],
                std_root_override: Some(PathBuf::from("std")),
                package_store_root_override: Some(PathBuf::from(".fol/pkg")),
                ..FrontendWorkspaceConfig::default()
            },
        )
        .unwrap();

        assert_eq!(workspace.members.len(), 1);
        assert_eq!(workspace.std_root_override, Some(root.join("std")));
        assert_eq!(
            workspace.package_store_root_override,
            Some(root.join(".fol/pkg"))
        );
        assert_eq!(workspace.build_root, root.join(".fol/build"));
        assert_eq!(workspace.cache_root, root.join(".fol/cache"));
        assert_eq!(workspace.git_cache_root, root.join(".fol/cache/git"));
        assert_eq!(workspace.install_prefix, root.join(".fol/install"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_config_loading_extracts_std_and_package_store_overrides() {
        let root = fol_testkit::TempFixture::new("fol_frontend_config_std_pkg");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("fol.work.yaml"),
            "members:\n  - app\nstd_root: std\npackage_store_root: .fol/pkg\n",
        )
        .unwrap();

        let config = load_workspace_config(&WorkspaceRoot::new(root.to_path_buf())).unwrap();

        assert_eq!(config.std_root_override, Some(PathBuf::from("std")));
        assert_eq!(
            config.package_store_root_override,
            Some(PathBuf::from(".fol/pkg"))
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_config_loading_extracts_build_and_cache_overrides() {
        let root = fol_testkit::TempFixture::new("fol_frontend_config_build_cache");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("fol.work.yaml"),
            "members:\n  - app\nbuild_root: .artifacts/build\ncache_root: .artifacts/cache\ninstall_prefix: .artifacts/install\n",
        )
        .unwrap();

        let config = load_workspace_config(&WorkspaceRoot::new(root.to_path_buf())).unwrap();

        assert_eq!(
            config.build_root_override,
            Some(PathBuf::from(".artifacts/build"))
        );
        assert_eq!(
            config.cache_root_override,
            Some(PathBuf::from(".artifacts/cache"))
        );
        assert_eq!(config.git_cache_root_override, None);
        assert_eq!(
            config.install_prefix_override,
            Some(PathBuf::from(".artifacts/install"))
        );

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_from_config_prefers_explicit_build_and_cache_roots() {
        let root = fol_testkit::TempFixture::new("fol_frontend_workspace_paths");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"app\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();

        let workspace = FrontendWorkspace::from_config(
            WorkspaceRoot::new(root.to_path_buf()),
            &FrontendWorkspaceConfig {
                members: vec![PathBuf::from("app")],
                build_root_override: Some(PathBuf::from(".artifacts/build")),
                cache_root_override: Some(PathBuf::from(".artifacts/cache")),
                git_cache_root_override: Some(PathBuf::from(".artifacts/git-cache")),
                install_prefix_override: Some(PathBuf::from(".artifacts/install")),
                ..FrontendWorkspaceConfig::default()
            },
        )
        .unwrap();

        assert_eq!(workspace.build_root, root.join(".artifacts/build"));
        assert_eq!(workspace.cache_root, root.join(".artifacts/cache"));
        assert_eq!(workspace.git_cache_root, root.join(".artifacts/git-cache"));
        assert_eq!(workspace.install_prefix, root.join(".artifacts/install"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_info_summary_renders_stable_core_fields() {
        let workspace = FrontendWorkspace::new(WorkspaceRoot::new(PathBuf::from("/tmp/demo")));

        let lines = workspace.info_summary_lines();
        assert!(lines.contains(&"root=/tmp/demo".to_string()));
        assert!(lines.contains(&"members=0".to_string()));
        assert!(lines.contains(&"build_root=/tmp/demo/.fol/build".to_string()));
        assert!(lines.contains(&"cache_root=/tmp/demo/.fol/cache".to_string()));
        assert!(lines.contains(&"git_cache_root=/tmp/demo/.fol/cache/git".to_string()));
        assert!(lines.contains(&"install_prefix=/tmp/demo/.fol/install".to_string()));
        assert!(
            lines
                .iter()
                .any(|line| line.starts_with("std_root=bundled:")),
            "workspace info should surface bundled std by default: {lines:?}"
        );
    }

    #[test]
    fn workspace_info_summary_includes_override_roots_when_present() {
        let workspace = FrontendWorkspace {
            root: WorkspaceRoot::new(PathBuf::from("/tmp/demo")),
            members: Vec::new(),
            std_root_override: Some(PathBuf::from("/tmp/demo/std")),
            package_store_root_override: Some(PathBuf::from("/tmp/demo/.fol/pkg")),
            build_root: PathBuf::from("/tmp/demo/.fol/build"),
            cache_root: PathBuf::from("/tmp/demo/.fol/cache"),
            git_cache_root: PathBuf::from("/tmp/demo/.fol/cache/git"),
            install_prefix: PathBuf::from("/tmp/demo/.fol/install"),
        };

        let lines = workspace.info_summary_lines();
        assert!(lines.contains(&"std_root=override:/tmp/demo/std".to_string()));
        assert!(lines.contains(&"package_store_root=/tmp/demo/.fol/pkg".to_string()));
    }

    #[test]
    fn explicit_root_overrides_win_over_workspace_config_roots() {
        let root = fol_testkit::TempFixture::new("fol_frontend_workspace_precedence");
        let app = root.join("app");
        fs::create_dir_all(&app).unwrap();
        fs::write(
            app.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"app\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();
        fs::write(
            root.join("fol.work.yaml"),
            "members:\n  - app\nstd_root: std\npackage_store_root: .fol/pkg\nbuild_root: .ws/build\ncache_root: .ws/cache\ngit_cache_root: .ws/git-cache\n",
        )
        .unwrap();

        let workspace = load_frontend_workspace(
            &DiscoveredRoot::Workspace(WorkspaceRoot::new(root.to_path_buf())),
            &FrontendConfig {
                std_root_override: Some(root.join("env-std")),
                package_store_root_override: Some(root.join("env-pkg")),
                build_root_override: Some(root.join("env-build")),
                cache_root_override: Some(root.join("env-cache")),
                git_cache_root_override: Some(root.join("env-git-cache")),
                ..FrontendConfig::default()
            },
        )
        .unwrap();

        // A CLI flag or FOL_* env var is a deliberate, per-invocation choice,
        // so it outranks what the workspace file declares. One rule, applied to
        // every root, in one place.
        assert_eq!(workspace.std_root_override, Some(root.join("env-std")));
        assert_eq!(
            workspace.package_store_root_override,
            Some(root.join("env-pkg"))
        );
        assert_eq!(workspace.build_root, root.join("env-build"));
        assert_eq!(workspace.cache_root, root.join("env-cache"));
        assert_eq!(workspace.git_cache_root, root.join("env-git-cache"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn loading_single_package_workspace_applies_frontend_root_overrides() {
        let root = fol_testkit::TempFixture::new("fol_frontend_package_load");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("build.fol"),
            "pro[] build(): non = {\n    var build = .build();\n    build.meta({ name = \"app\", version = \"0.1.0\" });\n    return;\n};\n",
        )
        .unwrap();

        let workspace = load_frontend_workspace(
            &DiscoveredRoot::Package(PackageRoot::new(root.to_path_buf())),
            &FrontendConfig {
                std_root_override: Some(root.join("std")),
                package_store_root_override: Some(root.join(".fol/pkg")),
                build_root_override: Some(root.join(".artifacts/build")),
                cache_root_override: Some(root.join(".artifacts/cache")),
                git_cache_root_override: Some(root.join(".artifacts/git-cache")),
                ..FrontendConfig::default()
            },
        )
        .unwrap();

        assert_eq!(workspace.members.len(), 1);
        assert_eq!(workspace.std_root_override, Some(root.join("std")));
        assert_eq!(
            workspace.package_store_root_override,
            Some(root.join(".fol/pkg"))
        );
        assert_eq!(workspace.build_root, root.join(".artifacts/build"));
        assert_eq!(workspace.cache_root, root.join(".artifacts/cache"));
        assert_eq!(workspace.git_cache_root, root.join(".artifacts/git-cache"));

        fs::remove_dir_all(root).ok();
    }

    #[test]
    fn workspace_config_merges_overrides_with_local_yaml_precedence() {
        let root = fol_testkit::TempFixture::new("fol_frontend_work_overrides");
        fs::create_dir_all(&root).unwrap();
        fs::write(
            root.join("fol.work.yaml"),
            concat!(
                "members:\n",
                "  - app\n",
                "overrides:\n",
                "  git+https://github.com/fol-libs/libcolr.git: ../shared_colr\n",
                "  \"https://github.com/fol-libs/libsafe.git\": \"../libsafe\"\n",
            ),
        )
        .unwrap();
        fs::write(
            root.join("fol.work.local.yaml"),
            concat!(
                "overrides:\n",
                "  git+https://github.com/fol-libs/libcolr.git: ../my_colr\n",
            ),
        )
        .unwrap();

        let config = load_workspace_config(&WorkspaceRoot::new(root.to_path_buf())).unwrap();
        assert_eq!(
            config
                .overrides
                .get("git+https://github.com/fol-libs/libcolr.git"),
            Some(&PathBuf::from("../my_colr"))
        );
        assert_eq!(
            config
                .overrides
                .get("https://github.com/fol-libs/libsafe.git"),
            Some(&PathBuf::from("../libsafe"))
        );

        let workspace = FrontendWorkspace::new(WorkspaceRoot::new(root.to_path_buf()));
        let resolved = super::load_workspace_overrides(&workspace).unwrap();
        assert!(resolved.iter().any(|(target, path)| {
            target == "git+https://github.com/fol-libs/libcolr.git"
                && path == &root.join("../my_colr")
        }));

        fs::remove_dir_all(root).ok();
    }
}
