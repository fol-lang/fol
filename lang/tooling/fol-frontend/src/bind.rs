//! `fol tool bind c` and automatic `.fol/abi/` manifest synchronization.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::{
    cli::BindCCommand,
    interop::{resolve_interop_compiler, resolve_interop_temporary_parent},
    FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind, FrontendResult,
    FrontendWorkspace,
};

pub fn default_manifest_path(package_root: &Path, alias: &str) -> PathBuf {
    fol_abi::import_manifest_path(package_root, alias)
}

/// Evaluates `build.fol` and refreshes `.fol/abi/<alias>.folabi.json` for declared C imports.
pub fn bind_c_command(
    command: &BindCCommand,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let discovered = crate::require_discovered_root(&config.working_directory)?;
    let package_root = match &discovered {
        crate::DiscoveredRoot::Workspace(root) => root.root.clone(),
        crate::DiscoveredRoot::Package(root) => root.root.clone(),
    };
    let mut effective_config = config.clone();
    if let Some(target) = &command.target {
        effective_config.build_target_override = Some(target.clone());
    }
    let workspace = crate::load_frontend_workspace(&discovered, &effective_config)?;
    let Some(mut evaluated) =
        crate::compile::evaluate_package_build(&package_root, &effective_config)?
    else {
        return Err(invalid(format!(
            "no build.fol found in '{}'",
            package_root.display()
        )));
    };
    crate::compile::resolve_artifact_dependency_c_imports(
        &workspace,
        &effective_config,
        &package_root,
        &mut evaluated,
    )?;

    let mut selected: Vec<(
        fol_package::BuildCImportAttachment,
        fol_types::ResolvedTarget,
        fol_abi::CapabilityModel,
    )> = Vec::new();
    let mut seen_aliases = std::collections::BTreeSet::new();
    for attachment in evaluated.result.graph.c_imports() {
        if attachment.overlay.is_none() {
            continue;
        }
        if let Some(only) = command.alias.as_deref() {
            if attachment.alias != only {
                continue;
            }
        }
        if !seen_aliases.insert(attachment.alias.clone()) {
            continue;
        }
        let artifact = evaluated.result.graph.artifact(attachment.artifact_id);
        let target = resolve_attachment_target(attachment, artifact, &effective_config)?;
        let model = artifact_capability_model(artifact, &evaluated.evaluated);
        selected.push((attachment.clone(), target, model));
    }

    if selected.is_empty() {
        return Err(match command.alias.as_deref() {
            Some(alias) => invalid(format!(
                "build.fol in '{}' declares no C import with alias '{alias}'",
                package_root.display()
            )),
            None => invalid(format!(
                "build.fol in '{}' declares no C imports with inline contracts",
                package_root.display()
            )),
        });
    }

    let progress = crate::progress::BuildProgress::start(
        effective_config.output.mode,
        selected.len(),
        "c-imports",
    );
    let mut bound_count = 0usize;
    let mut result = FrontendCommandResult::new("tool bind c", String::new());
    let mut summaries = Vec::new();
    for (attachment, target, model) in &selected {
        progress.set_stage(
            crate::progress::StageKind::Bind,
            attachment.alias.clone(),
            Some(target.as_str().to_string()),
            true,
        );
        let manifest = bind_one_attachment(
            Some(&workspace),
            &package_root,
            attachment,
            target,
            *model,
            &effective_config,
        )?;
        let out = default_manifest_path(&package_root, &attachment.alias);
        fol_interop::write_import_manifest_atomic(&out, &manifest).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("could not write {}: {error}", out.display()),
            )
        })?;
        bound_count += manifest.interface.routines.len();
        summaries.push(format!(
            "{} ({})",
            manifest.interface.alias,
            manifest.interface_fingerprint()
        ));
        result.artifacts.push(crate::FrontendArtifactSummary::new(
            crate::FrontendArtifactKind::AbiManifest,
            manifest.interface.alias.clone(),
            Some(out),
        ));
    }
    let timing = progress.finish();
    result.summary = format!(
        "bound {} routine(s) across {} C import(s): {}",
        bound_count,
        selected.len(),
        summaries.join(", ")
    );
    Ok(result.with_timing(timing))
}

/// Ensures `.fol/abi/<alias>.folabi.json` is present and fresh for every C import attached to an artifact.
pub fn load_c_import_interfaces(
    workspace: Option<&FrontendWorkspace>,
    package_root: &Path,
    attachments: &[fol_package::BuildCImportAttachment],
    target: &fol_types::ResolvedTarget,
    model: fol_abi::CapabilityModel,
    config: &FrontendConfig,
) -> FrontendResult<Vec<fol_abi::ImportedInterface>> {
    let mut interfaces = Vec::new();
    let mut seen_aliases = std::collections::BTreeSet::new();

    for attachment in attachments {
        if attachment.overlay.is_none() || !seen_aliases.insert(attachment.alias.clone()) {
            continue;
        }
        let path = default_manifest_path(package_root, &attachment.alias);
        let import_root = attachment
            .source_package_root
            .as_deref()
            .map(Path::new)
            .unwrap_or(package_root);
        let contract_digest = attachment.overlay.as_ref().map(|overlay| overlay.digest());
        let effective_target = resolve_target_override(attachment.target.as_deref(), target)?;
        let resolved_inputs =
            resolve_attachment_inputs(workspace, import_root, attachment, config)?;

        let cached = std::fs::read_to_string(&path).ok();
        if let Some(text) = cached {
            match fol_abi::ImportManifest::parse(&text) {
                Ok(manifest) if manifest.interface.alias == attachment.alias => {
                    let header_digest = file_digest(&resolved_inputs.header_path)?;
                    let provider_digest = file_digest(&resolved_inputs.provider_path)?;
                    let compiler_opt =
                        resolve_interop_compiler(attachment.compiler.as_deref(), config).ok();
                    let dep_paths: Vec<String> = if !attachment.provider_dependencies.is_empty() {
                        attachment.provider_dependencies.clone()
                    } else if matches!(
                        attachment.provider_kind,
                        fol_package::BuildCImportProviderKind::Shared
                            | fol_package::BuildCImportProviderKind::Dynamic
                    ) {
                        if let Some(ref compiler) = compiler_opt {
                            fol_interop::resolve_shared_dependencies(
                                &resolved_inputs.provider_path,
                                compiler,
                            )
                            .map(|paths| {
                                paths.into_iter().map(|p| p.display().to_string()).collect()
                            })
                            .unwrap_or_default()
                        } else {
                            Vec::new()
                        }
                    } else {
                        Vec::new()
                    };
                    let provider_deps = resolve_provider_dep_digests(import_root, &dep_paths)?;
                    let compiler_digest = compiler_opt
                        .as_deref()
                        .and_then(|compiler| file_digest(compiler).ok());
                    let mut includes = BTreeMap::new();
                    for include in &manifest.provenance.includes {
                        if let Ok(digest) = recorded_input_digest(import_root, &include.path) {
                            includes.insert(include.path.clone(), digest);
                        }
                    }
                    let expected_config_digest =
                        compute_bind_config_digest(attachment, &resolved_inputs, model)?;
                    let config_stale = check_bind_config_staleness(
                        &manifest,
                        attachment,
                        &resolved_inputs,
                        &expected_config_digest,
                    );
                    let stale_reason = manifest
                        .stale_input(
                            &header_digest,
                            contract_digest.as_deref(),
                            &provider_digest,
                            &includes,
                            &provider_deps,
                            compiler_digest.as_deref(),
                            Some(effective_target.as_str()),
                        )
                        .map(|stale| stale.to_string())
                        .or(config_stale);
                    match stale_reason {
                        None => {
                            interfaces.push(manifest.interface);
                            continue;
                        }
                        Some(stale) if config.frozen_abi => {
                            return Err(invalid(stale).with_note(format!(
                                "run `fol tool bind c --alias {}` or drop `--frozen-abi` to refresh '{}'",
                                attachment.alias,
                                path.display()
                            )));
                        }
                        Some(_) => {}
                    }
                }
                Ok(manifest) if config.frozen_abi => {
                    return Err(invalid(format!(
                        "the manifest at '{}' declares alias '{}', but build.fol attaches it as '{}'",
                        path.display(),
                        manifest.interface.alias,
                        attachment.alias
                    )));
                }
                Err(error) if config.frozen_abi => {
                    return Err(FrontendError::new(
                        FrontendErrorKind::InvalidInput,
                        format!("{}: {error}", path.display()),
                    )
                    .with_note(format!(
                        "run `fol code explain {}` or `fol tool bind c --alias {}`",
                        error.diagnostic_code(),
                        attachment.alias
                    )));
                }
                _ => {}
            }
        } else if config.frozen_abi {
            return Err(invalid(format!(
                "C import '{}' has no checked manifest at '{}' under --frozen-abi",
                attachment.alias,
                path.display()
            ))
            .with_note(format!(
                "run `fol tool bind c --alias {}` or drop `--frozen-abi`",
                attachment.alias
            )));
        }

        let manifest = bind_one_attachment(
            workspace,
            package_root,
            attachment,
            &effective_target,
            model,
            config,
        )?;
        fol_interop::write_import_manifest_atomic(&path, &manifest).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("could not write {}: {error}", path.display()),
            )
        })?;
        interfaces.push(manifest.interface);
    }

    Ok(interfaces)
}

fn bind_one_attachment(
    workspace: Option<&FrontendWorkspace>,
    package_root: &Path,
    attachment: &fol_package::BuildCImportAttachment,
    target: &fol_types::ResolvedTarget,
    model: fol_abi::CapabilityModel,
    config: &FrontendConfig,
) -> FrontendResult<fol_abi::ImportManifest> {
    if target.rust_target_triple() == fol_interop::CORTEX_M_STATIC_IMPORT_TARGET
        && attachment.system_headers.as_deref() == Some("host")
    {
        return Err(invalid(
            "Cortex-M imports require explicit include roots instead of host system headers",
        ));
    }
    let import_root = attachment
        .source_package_root
        .as_deref()
        .map(Path::new)
        .unwrap_or(package_root);
    let compiler = resolve_interop_compiler(attachment.compiler.as_deref(), config)?;
    let temporary_parent = resolve_interop_temporary_parent(package_root, config)?;
    let resolved = resolve_attachment_inputs(workspace, import_root, attachment, config)?;
    check_provider_files(attachment, import_root, &resolved.provider_path, target)?;

    let mut search = fol_interop::HeaderSearch {
        include_roots: attachment.include_roots.clone(),
        system_include_roots: attachment.system_include_roots.clone(),
        defines: attachment.defines.clone(),
        sysroot: attachment.sysroot.clone(),
        extra_headers: resolved.extra_headers.clone(),
    };
    for root_dir in &resolved.extra_system_include_roots {
        if !search.system_include_roots.contains(root_dir) {
            search.system_include_roots.push(root_dir.clone());
        }
    }
    for def in &resolved.extra_defines {
        if !search.defines.contains(def) {
            search.defines.push(def.clone());
        }
    }
    match attachment.system_headers.as_deref() {
        None => {}
        Some("host") => {
            search
                .extend_from_compiler(&compiler)
                .map_err(|error| invalid(format!("system_headers = \"host\": {error}")))?;
        }
        Some(other) => {
            return Err(invalid(format!(
                "C import '{}' has unknown system_headers = '{other}'; expected \"host\"",
                attachment.alias
            )));
        }
    }

    let mut manifest = fol_interop::bind_c(fol_interop::BindCRequest {
        alias: &attachment.alias,
        target: target.clone(),
        package_root: import_root,
        header: &resolved.header_path,
        provider: &resolved.provider_path,
        provider_kind: attachment.provider_kind,
        overlay: attachment.overlay.as_ref(),
        compiler: &compiler,
        temporary_parent: &temporary_parent,
        model,
        dialect: attachment.dialect.as_deref(),
        library_paths: &attachment.library_paths,
        provider_dependencies: &attachment.provider_dependencies,
        search,
    })
    .map_err(|error| FrontendError::new(FrontendErrorKind::CommandFailed, format!("{error}")))?;
    let config_digest = compute_bind_config_digest(attachment, &resolved, model)?;
    manifest
        .provenance
        .components
        .retain(|component| !component.starts_with("bind_config="));
    manifest
        .provenance
        .components
        .push(format!("bind_config={config_digest}"));
    Ok(manifest)
}

fn capability_model_label(model: fol_abi::CapabilityModel) -> &'static str {
    match model {
        fol_abi::CapabilityModel::Core => "core",
        fol_abi::CapabilityModel::Memo => "memo",
        fol_abi::CapabilityModel::Std => "std",
    }
}

fn compute_bind_config_digest(
    attachment: &fol_package::BuildCImportAttachment,
    resolved: &ResolvedAttachmentInputs,
    model: fol_abi::CapabilityModel,
) -> FrontendResult<String> {
    let mut rendered = String::new();
    rendered.push_str("dialect=");
    rendered.push_str(attachment.dialect.as_deref().unwrap_or("c17"));
    rendered.push('\n');
    rendered.push_str("model=");
    rendered.push_str(capability_model_label(model));
    rendered.push('\n');
    rendered.push_str("sysroot=");
    if let Some(sysroot) = &attachment.sysroot {
        rendered.push_str(sysroot);
    }
    rendered.push('\n');
    rendered.push_str("system_headers=");
    if let Some(system_headers) = &attachment.system_headers {
        rendered.push_str(system_headers);
    }
    rendered.push('\n');
    for root in &attachment.include_roots {
        rendered.push_str("include_root=");
        rendered.push_str(root);
        rendered.push('\n');
    }
    for root in attachment
        .system_include_roots
        .iter()
        .chain(resolved.extra_system_include_roots.iter())
    {
        rendered.push_str("system_include_root=");
        rendered.push_str(root);
        rendered.push('\n');
    }
    for define in attachment
        .defines
        .iter()
        .chain(resolved.extra_defines.iter())
    {
        rendered.push_str("define=");
        rendered.push_str(define);
        rendered.push('\n');
    }
    for (raw, path) in attachment
        .extra_headers
        .iter()
        .zip(resolved.extra_headers.iter())
    {
        let digest = file_digest(path)?;
        rendered.push_str("extra_header=");
        rendered.push_str(raw);
        rendered.push(':');
        rendered.push_str(&digest);
        rendered.push('\n');
    }
    Ok(fol_abi::sha256_hex(rendered.as_bytes()))
}

fn check_bind_config_staleness(
    manifest: &fol_abi::ImportManifest,
    attachment: &fol_package::BuildCImportAttachment,
    resolved: &ResolvedAttachmentInputs,
    expected_config_digest: &str,
) -> Option<String> {
    let expected_dialect = attachment.dialect.as_deref().unwrap_or("c17");
    if manifest.provenance.dialect != expected_dialect {
        return Some(format!(
            "the C dialect for import '{}' changed from '{}' to '{}'",
            attachment.alias, manifest.provenance.dialect, expected_dialect
        ));
    }
    if manifest.provenance.include_roots != attachment.include_roots {
        return Some(format!(
            "the include roots for C import '{}' changed since it was bound",
            attachment.alias
        ));
    }
    if manifest.provenance.sysroot != attachment.sysroot {
        return Some(format!(
            "the sysroot for C import '{}' changed since it was bound",
            attachment.alias
        ));
    }
    if attachment.system_headers.is_none() {
        let mut expected_defines = attachment.defines.clone();
        for def in &resolved.extra_defines {
            if !expected_defines.contains(def) {
                expected_defines.push(def.clone());
            }
        }
        if manifest.provenance.defines != expected_defines {
            return Some(format!(
                "the preprocessor defines for C import '{}' changed since it was bound",
                attachment.alias
            ));
        }
        let mut expected_sys_roots = attachment.system_include_roots.clone();
        for root in &resolved.extra_system_include_roots {
            if !expected_sys_roots.contains(root) {
                expected_sys_roots.push(root.clone());
            }
        }
        if manifest.provenance.system_include_roots != expected_sys_roots {
            return Some(format!(
                "the system include roots for C import '{}' changed since it was bound",
                attachment.alias
            ));
        }
    }
    if let Some(recorded) = manifest
        .provenance
        .components
        .iter()
        .find_map(|entry| entry.strip_prefix("bind_config="))
    {
        if recorded != expected_config_digest {
            return Some(format!(
                "the bind configuration for C import '{}' changed since it was bound",
                attachment.alias
            ));
        }
    } else if attachment.system_headers.is_some() || !attachment.extra_headers.is_empty() {
        return Some(format!(
            "the bind configuration for C import '{}' is missing a config digest",
            attachment.alias
        ));
    }
    None
}

pub(crate) struct ResolvedAttachmentInputs {
    pub header_path: PathBuf,
    pub extra_headers: Vec<PathBuf>,
    pub provider_path: PathBuf,
    pub extra_system_include_roots: Vec<String>,
    pub extra_defines: Vec<String>,
}

pub(crate) fn resolve_attachment_inputs(
    workspace: Option<&FrontendWorkspace>,
    package_root: &Path,
    attachment: &fol_package::BuildCImportAttachment,
    config: &FrontendConfig,
) -> FrontendResult<ResolvedAttachmentInputs> {
    let mut pkg_cache: BTreeMap<String, fol_interop::ResolvedPkgConfig> = BTreeMap::new();
    let mut extra_system_include_roots = Vec::new();
    let mut extra_defines = Vec::new();

    let needs_compiler = attachment.header_pkg_config().is_some()
        || attachment.provider_pkg_config().is_some()
        || attachment
            .extra_headers
            .iter()
            .any(|extra| fol_package::build_graph::pkg_config_header_reference(extra).is_some());
    let compiler = if needs_compiler {
        Some(resolve_interop_compiler(
            attachment.compiler.as_deref(),
            config,
        )?)
    } else {
        None
    };

    let header_path = if let Some((pkg, rel)) = attachment.header_pkg_config() {
        let info = match pkg_cache.get(pkg) {
            Some(cached) => cached.clone(),
            None => {
                let resolved = fol_interop::resolve_pkg_config_for_compiler(
                    pkg,
                    compiler.as_deref().expect("compiler resolved"),
                )
                .map_err(|error| invalid(error.to_string()))?;
                pkg_cache.insert(pkg.to_string(), resolved.clone());
                resolved
            }
        };
        let (path, roots) = info
            .resolve_header(rel, compiler.as_deref().expect("compiler resolved"))
            .map_err(|error| invalid(error.to_string()))?;
        for root_dir in roots {
            if !extra_system_include_roots.contains(&root_dir) {
                extra_system_include_roots.push(root_dir);
            }
        }
        for def in &info.defines {
            if !extra_defines.contains(def) {
                extra_defines.push(def.clone());
            }
        }
        path
    } else {
        package_root.join(&attachment.header)
    };

    let mut extra_headers = Vec::with_capacity(attachment.extra_headers.len());
    for extra in &attachment.extra_headers {
        let extra_path = if let Some((pkg, rel)) =
            fol_package::build_graph::pkg_config_header_reference(extra)
        {
            let info = match pkg_cache.get(pkg) {
                Some(cached) => cached.clone(),
                None => {
                    let resolved = fol_interop::resolve_pkg_config_for_compiler(
                        pkg,
                        compiler.as_deref().expect("compiler resolved"),
                    )
                    .map_err(|error| invalid(error.to_string()))?;
                    pkg_cache.insert(pkg.to_string(), resolved.clone());
                    resolved
                }
            };
            let (path, roots) = info
                .resolve_header(rel, compiler.as_deref().expect("compiler resolved"))
                .map_err(|error| invalid(error.to_string()))?;
            for root_dir in roots {
                if !extra_system_include_roots.contains(&root_dir) {
                    extra_system_include_roots.push(root_dir);
                }
            }
            for def in &info.defines {
                if !extra_defines.contains(def) {
                    extra_defines.push(def.clone());
                }
            }
            path
        } else {
            package_root.join(extra)
        };
        extra_headers.push(extra_path);
    }

    let provider_path = if let Some((pkg, explicit_lib)) = attachment.provider_pkg_config() {
        let info = match pkg_cache.get(pkg) {
            Some(cached) => cached.clone(),
            None => {
                let resolved = fol_interop::resolve_pkg_config_for_compiler(
                    pkg,
                    compiler.as_deref().expect("compiler resolved"),
                )
                .map_err(|error| invalid(error.to_string()))?;
                pkg_cache.insert(pkg.to_string(), resolved.clone());
                resolved
            }
        };
        info.resolve_library(
            explicit_lib,
            attachment.provider_kind,
            compiler.as_deref().expect("compiler resolved"),
        )
        .map_err(|error| invalid(error.to_string()))?
    } else {
        resolve_attachment_provider(workspace, package_root, attachment, config)?
    };

    Ok(ResolvedAttachmentInputs {
        header_path,
        extra_headers,
        provider_path,
        extra_system_include_roots,
        extra_defines,
    })
}

fn resolve_attachment_provider(
    workspace: Option<&FrontendWorkspace>,
    package_root: &Path,
    attachment: &fol_package::BuildCImportAttachment,
    config: &FrontendConfig,
) -> FrontendResult<PathBuf> {
    let Some((alias, export)) = attachment.provider_dependency_file() else {
        return Ok(package_root.join(&attachment.provider));
    };
    let Some(workspace) = workspace else {
        return Err(invalid(format!(
            "C import '{}' references dependency provider '{}' without a workspace context",
            attachment.alias, attachment.provider
        )));
    };
    let (root, role_path) =
        crate::compile::resolve_dependency_file(workspace, config, package_root, alias, export)?;
    fol_package::build_link_plan::validate_role_path(
        alias,
        &root,
        &role_path,
        attachment.provider_kind.native_kind(),
    )
    .map_err(|error| invalid(error.to_string()))
}

fn resolve_attachment_target(
    attachment: &fol_package::BuildCImportAttachment,
    artifact: Option<&fol_package::BuildArtifact>,
    config: &FrontendConfig,
) -> FrontendResult<fol_types::ResolvedTarget> {
    if let Some(declared) = attachment.target.as_deref() {
        return fol_types::ResolvedTarget::resolve(declared)
            .map_err(|error| invalid(format!("unknown target '{declared}': {error}")));
    }
    if let Some(artifact) = artifact {
        return Ok(artifact.target.clone());
    }
    match config.build_target_override.as_deref() {
        Some(triple) => fol_types::ResolvedTarget::resolve(triple)
            .map_err(|error| invalid(format!("unknown target '{triple}': {error}"))),
        None => fol_types::ResolvedTarget::host()
            .map_err(|error| invalid(format!("could not resolve host target: {error}"))),
    }
}

fn resolve_target_override(
    declared: Option<&str>,
    fallback: &fol_types::ResolvedTarget,
) -> FrontendResult<fol_types::ResolvedTarget> {
    match declared {
        Some(triple) => fol_types::ResolvedTarget::resolve(triple)
            .map_err(|error| invalid(format!("unknown target '{triple}': {error}"))),
        None => Ok(fallback.clone()),
    }
}

fn artifact_capability_model(
    artifact: Option<&fol_package::BuildArtifact>,
    evaluated: &fol_build::eval::EvaluatedBuildProgram,
) -> fol_abi::CapabilityModel {
    let has_std = evaluated.dependencies.iter().any(|dep| {
        dep.source_kind == fol_build::DependencySourceKind::Internal && dep.package == "standard"
    });
    match artifact.map(|a| a.fol_model) {
        Some(fol_package::build_artifact::BuildArtifactFolModel::Core) => {
            fol_abi::CapabilityModel::Core
        }
        _ if has_std => fol_abi::CapabilityModel::Std,
        _ => fol_abi::CapabilityModel::Memo,
    }
}

fn check_provider_files(
    attachment: &fol_package::BuildCImportAttachment,
    package_root: &Path,
    provider: &Path,
    target: &fol_types::ResolvedTarget,
) -> FrontendResult<()> {
    use fol_package::build_link_plan::check_native_file;

    let consumer = &attachment.alias;
    let label = format!(
        "provider '{}' of C import '{consumer}'",
        attachment.provider
    );
    let mut errors: Vec<_> = check_native_file(&label, provider, consumer, target)
        .into_iter()
        .collect();
    for dependency in &attachment.provider_dependencies {
        errors.extend(check_native_file(
            &format!("provider dependency '{dependency}' of C import '{consumer}'"),
            &package_root.join(dependency),
            consumer,
            target,
        ));
    }
    if errors.is_empty() {
        return Ok(());
    }
    Err(FrontendError::new(
        FrontendErrorKind::InvalidInput,
        format!(
            "{} provider file(s) of C import '{}' cannot be linked for {}",
            errors.len(),
            attachment.alias,
            target.as_str()
        ),
    )
    .with_diagnostics(&errors))
}

fn resolve_provider_dep_digests(
    package_root: &Path,
    deps: &[String],
) -> FrontendResult<Vec<fol_abi::ProviderDependency>> {
    let mut out = Vec::with_capacity(deps.len());
    for raw in deps {
        let path = package_root.join(raw);
        let canonical = path.canonicalize().unwrap_or(path);
        out.push(fol_abi::ProviderDependency {
            path: canonical.display().to_string(),
            digest: file_digest(&canonical)?,
        });
    }
    Ok(out)
}

fn recorded_input_digest(package_root: &Path, relative: &str) -> FrontendResult<String> {
    file_digest(&package_root.join(relative))
}

fn file_digest(path: &Path) -> FrontendResult<String> {
    let bytes = std::fs::read(path).map_err(|error| {
        invalid(format!(
            "could not read C import input '{}': {error}",
            path.display()
        ))
    })?;
    Ok(fol_abi::sha256_hex(&bytes))
}

fn invalid(message: impl Into<String>) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

#[cfg(test)]
mod tests {
    use super::{
        check_bind_config_staleness, compute_bind_config_digest, ResolvedAttachmentInputs,
    };

    fn sample_manifest_and_attachment(
        extra_path: std::path::PathBuf,
    ) -> (
        fol_abi::ImportManifest,
        fol_package::BuildCImportAttachment,
        ResolvedAttachmentInputs,
    ) {
        let target = fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap();
        let attachment = fol_package::BuildCImportAttachment {
            artifact_id: fol_package::BuildArtifactId(0),
            alias: "demo".to_string(),
            header: "native/demo.h".to_string(),
            extra_headers: vec!["native/extra.h".to_string()],
            provider: "native/libdemo.a".to_string(),
            provider_kind: fol_package::BuildCImportProviderKind::Static,
            overlay: None,
            target: None,
            dialect: Some("c17".to_string()),
            compiler: None,
            sysroot: Some("/sdk".to_string()),
            include_roots: vec!["native".to_string()],
            system_include_roots: vec!["/sysinc".to_string()],
            library_paths: Vec::new(),
            provider_dependencies: Vec::new(),
            defines: vec!["FEATURE=1".to_string()],
            system_headers: None,
            source_package_root: None,
        };
        let resolved = ResolvedAttachmentInputs {
            header_path: extra_path.with_file_name("demo.h"),
            extra_headers: vec![extra_path],
            provider_path: std::path::PathBuf::from("native/libdemo.a"),
            extra_system_include_roots: Vec::new(),
            extra_defines: Vec::new(),
        };
        let digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Memo)
                .unwrap();
        let manifest = fol_abi::ImportManifest {
            interface: fol_abi::ImportedInterface {
                alias: "demo".to_string(),
                target,
                types: fol_abi::AbiTypeTable::new(),
                routines: Vec::new(),
                type_aliases: std::collections::BTreeMap::new(),
                constants: std::collections::BTreeMap::new(),
            },
            provenance: fol_abi::ImportProvenance {
                dialect: "c17".to_string(),
                include_roots: vec!["native".to_string()],
                system_include_roots: vec!["/sysinc".to_string()],
                defines: vec!["FEATURE=1".to_string()],
                sysroot: Some("/sdk".to_string()),
                components: vec![format!("bind_config={digest}")],
                ..fol_abi::ImportProvenance::default()
            },
        };
        (manifest, attachment, resolved)
    }

    #[test]
    fn bind_config_staleness_detects_defines_dialect_model_and_extra_header_changes() {
        let fixture = fol_testkit::TempFixture::new("fol_bind_stale_config");
        std::fs::create_dir_all(fixture.path()).unwrap();
        let extra = fixture.path().join("extra.h");
        std::fs::write(&extra, "int a;\n").unwrap();

        let (manifest, mut attachment, resolved) = sample_manifest_and_attachment(extra.clone());
        let same_digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Memo)
                .unwrap();
        assert!(
            check_bind_config_staleness(&manifest, &attachment, &resolved, &same_digest).is_none()
        );

        let core_digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Core)
                .unwrap();
        assert!(
            check_bind_config_staleness(&manifest, &attachment, &resolved, &core_digest).is_some()
        );

        attachment.defines = vec!["FEATURE=2".to_string()];
        let def_digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Memo)
                .unwrap();
        assert!(
            check_bind_config_staleness(&manifest, &attachment, &resolved, &def_digest).is_some()
        );

        attachment.defines = vec!["FEATURE=1".to_string()];
        attachment.dialect = Some("c11".to_string());
        let dialect_digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Memo)
                .unwrap();
        assert!(
            check_bind_config_staleness(&manifest, &attachment, &resolved, &dialect_digest)
                .is_some()
        );

        attachment.dialect = Some("c17".to_string());
        std::fs::write(&extra, "int a; int b;\n").unwrap();
        let edited_extra_digest =
            compute_bind_config_digest(&attachment, &resolved, fol_abi::CapabilityModel::Memo)
                .unwrap();
        assert!(check_bind_config_staleness(
            &manifest,
            &attachment,
            &resolved,
            &edited_extra_digest
        )
        .is_some());
    }
}
