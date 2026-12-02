//! `fol tool bind c`.
//!
//! The one place a FOL author asks for the C pipeline by hand. Everything it
//! needs is on the command line, and its whole output is one checked manifest
//! written where the author said to put it.

use std::path::{Path, PathBuf};

use crate::{
    cli::BindCCommand, FrontendCommandResult, FrontendConfig, FrontendError, FrontendErrorKind,
    FrontendResult,
};

pub fn bind_c_command(
    command: &BindCCommand,
    config: &FrontendConfig,
) -> FrontendResult<FrontendCommandResult> {
    let package_root = &config.working_directory;
    let target = resolve_target(command.target.as_deref(), config)?;
    if target.rust_target_triple() == fol_interop::CORTEX_M_STATIC_IMPORT_TARGET
        && command.host_system_headers
    {
        return Err(invalid(
            "Cortex-M imports require explicit include roots instead of host system headers",
        ));
    }
    let provider_kind = fol_package::BuildCImportProviderKind::parse(&command.provider_kind)
        .ok_or_else(|| {
            invalid(format!(
                "--provider-kind must be one of {}, got '{}'",
                fol_package::BuildCImportProviderKind::ACCEPTED.join(", "),
                command.provider_kind
            ))
        })?;
    let model = match command.fol_model.as_deref().unwrap_or("memo") {
        "core" => fol_abi::CapabilityModel::Core,
        "memo" => fol_abi::CapabilityModel::Memo,
        "std" => fol_abi::CapabilityModel::Std,
        other => {
            return Err(invalid(format!(
                "--fol-model must be core, memo, or std, got '{other}'"
            )))
        }
    };

    // The compiler and the probe directory are the two things the pipeline
    // cannot invent. Section 4.13 disables ambient discovery, so an unset
    // variable is a refusal rather than a search.
    let compiler = required_path(
        config.interop_compiler_override.as_deref(),
        "FOL_INTEROP_GCC",
    )?;
    let temporary_parent = required_path(
        config.interop_temporary_parent_override.as_deref(),
        "FOL_INTEROP_TEMP",
    )?;
    check_provider_files(command, package_root, &target)?;

    let manifest = fol_interop::bind_c(fol_interop::BindCRequest {
        alias: &command.alias,
        target,
        package_root,
        header: &package_root.join(&command.header),
        provider: &package_root.join(&command.provider),
        provider_kind,
        annotations: command
            .annotations
            .as_ref()
            .map(|path| package_root.join(path))
            .as_deref(),
        compiler,
        temporary_parent,
        model,
        // The search inputs are explicit, in the order written. Section 4.13
        // disables ambient `CPATH`/SDK/sysroot discovery in reproducible mode,
        // and this command is reproducible mode.
        dialect: command.dialect.as_deref(),
        library_paths: &command.library_paths,
        provider_dependencies: &command.provider_dependencies,
        search: host_search(command, compiler)?,
    })
    .map_err(|error| FrontendError::new(FrontendErrorKind::CommandFailed, format!("{error}")))?;

    let out = package_root.join(&command.out);
    if let Some(parent) = out.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::CommandFailed,
                format!("could not create {}: {error}", parent.display()),
            )
        })?;
    }
    let document = manifest.canonical_json();
    std::fs::write(&out, &document).map_err(|error| {
        FrontendError::new(
            FrontendErrorKind::CommandFailed,
            format!("could not write {}: {error}", out.display()),
        )
    })?;

    let mut result = FrontendCommandResult::new(
        "tool bind c",
        format!(
            "bound {} routine(s) from '{}' as namespace '{}' ({})",
            manifest.interface.routines.len(),
            command.header,
            manifest.interface.alias,
            manifest.interface_fingerprint(),
        ),
    );
    result.artifacts.push(crate::FrontendArtifactSummary::new(
        crate::FrontendArtifactKind::AbiManifest,
        manifest.interface.alias.clone(),
        Some(out),
    ));
    Ok(result)
}

/// The search inputs, with the compiler's own defaults expanded in when asked.
///
/// Expanded *here*, into explicit roots and defines, rather than handed to the
/// scan as a mode. The scan keeps its rule that inputs are what the author
/// wrote; the manifest records every root and macro; and the fingerprint covers
/// them, so a machine whose compiler disagrees produces a visibly different
/// identity rather than the same one over different headers.
///
/// The author's own roots and defines come first and are never displaced: a
/// `--define` that contradicts a predefine is the author's, written last.
fn host_search(
    command: &BindCCommand,
    compiler: &Path,
) -> FrontendResult<fol_interop::HeaderSearch> {
    let mut search = fol_interop::HeaderSearch {
        include_roots: command.include_roots.clone(),
        system_include_roots: command.system_include_roots.clone(),
        defines: command.defines.clone(),
        sysroot: command.sysroot.clone(),
    };
    if command.host_system_headers {
        search
            .extend_from_compiler(compiler)
            .map_err(|error| invalid(format!("--host-system-headers: {error}")))?;
    }
    Ok(search)
}

/// Refuse a provider or provider dependency whose own header names another
/// target or object format, before the C pipeline inspects it.
fn check_provider_files(
    command: &BindCCommand,
    package_root: &Path,
    target: &fol_types::ResolvedTarget,
) -> FrontendResult<()> {
    use fol_package::build_link_plan::check_native_file;

    let consumer = &command.alias;
    let provider = format!("provider '{}' of C import '{consumer}'", command.provider);
    let mut errors: Vec<_> = check_native_file(
        &provider,
        &package_root.join(&command.provider),
        consumer,
        target,
    )
    .into_iter()
    .collect();
    for dependency in &command.provider_dependencies {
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
            command.alias,
            target.as_str()
        ),
    )
    .with_diagnostics(&errors))
}

fn resolve_target(
    explicit: Option<&str>,
    config: &FrontendConfig,
) -> FrontendResult<fol_types::ResolvedTarget> {
    match explicit.or(config.build_target_override.as_deref()) {
        Some(triple) => fol_types::ResolvedTarget::resolve(triple)
            .map_err(|error| invalid(format!("unknown target '{triple}': {error}"))),
        None => fol_types::ResolvedTarget::host()
            .map_err(|error| invalid(format!("could not resolve the host target: {error}"))),
    }
}

fn required_path<'a>(path: Option<&'a Path>, variable: &'static str) -> FrontendResult<&'a Path> {
    path.ok_or_else(|| {
        invalid(format!(
            "`fol tool bind c` requires explicit {variable} configuration; nothing is discovered \
             from the environment"
        ))
    })
}

fn invalid(message: impl Into<String>) -> FrontendError {
    FrontendError::new(FrontendErrorKind::InvalidInput, message)
}

/// Where a package's checked manifests live.
///
/// `interop/`, beside the annotation overlay, and deliberately not under
/// `build/`: section 4.13 calls this "checked-in integration data", and a
/// generated tree that every `.gitignore` excludes is the one place it must
/// not be. The two files for one import sit together -- `<alias>.toml` states
/// the contract, `<alias>.folabi.json` records what the pipeline accepted.
pub fn default_manifest_path(package_root: &Path, alias: &str) -> PathBuf {
    fol_abi::import_manifest_path(package_root, alias)
}

/// The current digest of an input the manifest recorded.
///
/// A missing file is reported as the staleness it is: the manifest names an
/// input that is no longer there.
fn recorded_input_digest(package_root: &Path, relative: &str) -> FrontendResult<String> {
    let path = package_root.join(relative);
    let bytes = std::fs::read(&path).map_err(|error| {
        invalid(format!(
            "the manifest records '{relative}', which could not be read: {error}"
        ))
    })?;
    Ok(fol_abi::sha256_hex(&bytes))
}

/// Load the checked import manifests for one package's C imports.
///
/// Compilation reads these rather than invoking a C preprocessor: section 4.13
/// splits the expensive pipeline into `fol tool bind c`, whose checked-in
/// output this consumes. A missing manifest is a refusal that names the
/// command to run, not a silent skip -- the alternative is a `use` of a
/// namespace that then has no routines in it.
pub fn load_c_import_interfaces(
    package_root: &Path,
    aliases: &[String],
) -> FrontendResult<Vec<fol_abi::ImportedInterface>> {
    let mut interfaces = Vec::with_capacity(aliases.len());
    for alias in aliases {
        let path = default_manifest_path(package_root, alias);
        let text = std::fs::read_to_string(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                invalid(format!(
                    "C import '{alias}' has no checked manifest at '{}'; run \
                     `fol tool bind c --alias {alias} ...` and check the result in",
                    path.display()
                ))
            } else {
                FrontendError::new(
                    FrontendErrorKind::CommandFailed,
                    format!("could not read {}: {error}", path.display()),
                )
            }
        })?;
        let manifest = fol_abi::ImportManifest::parse(&text).map_err(|error| {
            FrontendError::new(
                FrontendErrorKind::InvalidInput,
                format!("{}: {error}", path.display()),
            )
            .with_note(format!(
                "run `fol code explain {}` for what this manifest must contain",
                error.diagnostic_code()
            ))
        })?;
        if &manifest.interface.alias != alias {
            return Err(invalid(format!(
                "the manifest at '{}' declares alias '{}', but the build attaches it as '{alias}'",
                path.display(),
                manifest.interface.alias
            )));
        }
        // The manifest's own fingerprints only prove it was not hand-edited.
        // Whether it still describes the header is a separate question, and
        // the answer is two file reads.
        let header_digest = recorded_input_digest(package_root, &manifest.provenance.header)?;
        let annotations_digest = match &manifest.provenance.annotations {
            Some(relative) => Some(recorded_input_digest(package_root, relative)?),
            None => None,
        };
        let provider_digest = recorded_input_digest(package_root, &manifest.provenance.provider)?;
        // A declaration can live in a file the entry includes, so the entry's
        // own digest does not describe what was read. An include that has
        // since been deleted is absent from this map, which reads as changed
        // -- correctly: the manifest describes a header that is not there.
        let mut includes = std::collections::BTreeMap::new();
        for include in &manifest.provenance.includes {
            if let Ok(digest) = recorded_input_digest(package_root, &include.path) {
                includes.insert(include.path.clone(), digest);
            }
        }
        if let Some(stale) = manifest.stale_input(
            &header_digest,
            annotations_digest.as_deref(),
            &provider_digest,
            &includes,
        ) {
            return Err(invalid(format!("{stale}")).with_note(format!(
                "run `fol tool bind c --alias {alias} ...` again and check the result in",
            )));
        }
        interfaces.push(manifest.interface);
    }
    Ok(interfaces)
}
