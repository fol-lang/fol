use std::{
    collections::{BTreeMap, BTreeSet},
    path::{Component, Path, PathBuf},
};

use fol_build::{
    BuildArtifactId, BuildArtifactInput, BuildArtifactKind, BuildCImportProviderKind, BuildGraph,
    BuildOptimizeMode,
};
use gerc::{GenerationError, GenerationFingerprint, RustLinkArtifactKind, RustLinkAtom};
use linc::{
    contract::{
        AnalysisRequest, ArtifactFingerprint, ContractError, LinkAnalysisFingerprint, NativeInput,
    },
    native::{
        LibraryPreference, NativeAnalyzer, NativeError, NativeInspector, NativeResolver,
        ResolverConfiguration,
    },
};
use parc::contract::{SourceFingerprint, TargetFingerprint};

use crate::{
    analysis::{
        preflight_temporary_parent, strict_compile_only_policy, InteropAnalysisPolicyError,
    },
    generation::generate_raw_bindings,
    identity::compiled_component_revisions,
    smoke::{smoke_symbol, InteropSmokeError},
    source::{scan_complete_header_with_loaders, InteropSourceError},
    toolchain::{CertifiedCToolchain, InteropToolchainError},
};

pub(crate) const MAX_TRANSITIVE_NATIVE_DEPENDENCIES: usize = 128;

/// The provider kind is the author's declaration of what the file is; LINC
/// inspects the file to confirm it. Handing it the wrong input variant would
/// make a mismatch look like a missing symbol instead.
pub(crate) fn native_input_for(
    kind: BuildCImportProviderKind,
    provider: std::path::PathBuf,
) -> NativeInput {
    match kind {
        BuildCImportProviderKind::Object => NativeInput::ObjectPath(provider),
        BuildCImportProviderKind::Static => NativeInput::StaticLibraryPath(provider),
        BuildCImportProviderKind::Shared | BuildCImportProviderKind::Dynamic => {
            NativeInput::DynamicLibraryPath(provider)
        }
    }
}

/// The link role a declared provider kind must appear in.
fn expected_link_kind(kind: BuildCImportProviderKind) -> RustLinkArtifactKind {
    match kind {
        BuildCImportProviderKind::Object => RustLinkArtifactKind::Object,
        BuildCImportProviderKind::Static => RustLinkArtifactKind::StaticLibrary,
        BuildCImportProviderKind::Shared | BuildCImportProviderKind::Dynamic => {
            RustLinkArtifactKind::DynamicLibrary
        }
    }
}

fn capability_model(model: fol_build::BuildArtifactFolModel) -> fol_abi::CapabilityModel {
    match model {
        fol_build::BuildArtifactFolModel::Core => fol_abi::CapabilityModel::Core,
        fol_build::BuildArtifactFolModel::Memo => fol_abi::CapabilityModel::Memo,
    }
}

pub fn is_cortex_m_static_import_artifact(artifact: &fol_build::BuildArtifact) -> bool {
    artifact.target.rust_target_triple() == crate::CORTEX_M_STATIC_IMPORT_TARGET
        && artifact.kind == BuildArtifactKind::StaticLibrary
        && artifact.fol_model == fol_build::BuildArtifactFolModel::Core
        && artifact.board.is_none()
}

/// How a declared provider kind constrains resolution of what it pulls in.
///
/// A static provider must not acquire a dynamic dependency behind the author's
/// back, and vice versa: the declared kind is a promise about the final link,
/// not just about the one named file.
pub(crate) fn library_preference(kind: BuildCImportProviderKind) -> LibraryPreference {
    match kind {
        BuildCImportProviderKind::Static => LibraryPreference::StaticOnly,
        BuildCImportProviderKind::Object
        | BuildCImportProviderKind::Shared
        | BuildCImportProviderKind::Dynamic => LibraryPreference::DynamicOnly,
    }
}

/// Caller-owned paths and the authoritative evaluated graph for one H7 smoke
/// import. No source, ABI, provider, or generation evidence can be supplied;
/// a dependency's provider is supplied only as a location LINC then inspects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct H7ResolvedCImport {
    pub header: Option<PathBuf>,
    pub extra_headers: Vec<PathBuf>,
    pub provider: Option<PathBuf>,
    pub provider_dependencies: Option<Vec<String>>,
    pub extra_system_include_roots: Vec<String>,
    pub extra_defines: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct H7InteropRequest<'a> {
    graph: &'a BuildGraph,
    artifact: BuildArtifactId,
    package_root: &'a Path,
    compiler: &'a Path,
    temporary_parent: &'a Path,
    resolved_provider: Option<&'a Path>,
    resolved_providers: BTreeMap<String, &'a Path>,
    resolved_imports: BTreeMap<String, H7ResolvedCImport>,
    compilers: BTreeMap<String, &'a Path>,
}

impl<'a> H7InteropRequest<'a> {
    pub fn new(
        graph: &'a BuildGraph,
        artifact: BuildArtifactId,
        package_root: &'a Path,
        compiler: &'a Path,
        temporary_parent: &'a Path,
    ) -> Self {
        Self {
            graph,
            artifact,
            package_root,
            compiler,
            temporary_parent,
            resolved_provider: None,
            resolved_providers: BTreeMap::new(),
            resolved_imports: BTreeMap::new(),
            compilers: BTreeMap::new(),
        }
    }

    /// The provider a dependency package exports, already resolved inside that
    /// dependency. It stands in for the import's `$dep/<alias>/<export>` path.
    pub fn with_resolved_provider(mut self, provider: &'a Path) -> Self {
        self.resolved_provider = Some(provider);
        self
    }

    pub fn with_resolved_providers(mut self, providers: BTreeMap<String, &'a Path>) -> Self {
        self.resolved_providers = providers;
        self
    }

    pub fn with_resolved_imports(mut self, imports: BTreeMap<String, H7ResolvedCImport>) -> Self {
        self.resolved_imports = imports;
        self
    }

    pub fn with_compilers(mut self, compilers: BTreeMap<String, &'a Path>) -> Self {
        self.compilers = compilers;
        self
    }
}

/// Exact identities retained across the one promoted FOL interop handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct H7InteropReport {
    triple: &'static str,
    parc_revision: &'static str,
    linc_revision: &'static str,
    gerc_revision: &'static str,
    source: SourceFingerprint,
    target: TargetFingerprint,
    evidence: LinkAnalysisFingerprint,
    generation: GenerationFingerprint,
    provider: ArtifactFingerprint,
}

impl H7InteropReport {
    pub const fn source_fingerprint(self) -> SourceFingerprint {
        self.source
    }

    pub const fn target_fingerprint(self) -> TargetFingerprint {
        self.target
    }

    pub const fn evidence_fingerprint(self) -> LinkAnalysisFingerprint {
        self.evidence
    }

    pub const fn generation_fingerprint(self) -> GenerationFingerprint {
        self.generation
    }

    pub const fn provider_fingerprint(self) -> ArtifactFingerprint {
        self.provider
    }

    pub const fn parc_revision(self) -> &'static str {
        self.parc_revision
    }

    pub const fn linc_revision(self) -> &'static str {
        self.linc_revision
    }

    pub const fn gerc_revision(self) -> &'static str {
        self.gerc_revision
    }

    pub fn summary(self) -> String {
        format!(
            "target={} parc={} linc={} gerc={} source={} target_fingerprint={} evidence={} generation={} provider={}",
            self.triple,
            self.parc_revision(),
            self.linc_revision(),
            self.gerc_revision(),
            self.source,
            self.target,
            self.evidence,
            self.generation,
            self.provider,
        )
    }
}

/// The checked C imports of one artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct H7InteropBuild {
    reports: Vec<H7InteropReport>,
    linked: fol_abi::LinkedImportSet,
}

impl H7InteropBuild {
    /// The measured imports native code generation calls directly.
    pub fn linked_imports(&self) -> &fol_abi::LinkedImportSet {
        &self.linked
    }

    pub fn report(&self) -> H7InteropReport {
        self.reports[0]
    }

    pub fn reports(&self) -> &[H7InteropReport] {
        &self.reports
    }
}

struct AnalyzedCImport {
    bundled_archive: Option<(PathBuf, [u8; 32])>,
    report: H7InteropReport,
    linked: Option<fol_abi::LinkedImport>,
    smoke: Option<(String, Vec<PathBuf>)>,
}

/// Run the sole FOL production path from concrete build-graph inputs through
/// PARC, LINC, and GERC.
///
/// All target, graph, path, profile, and policy checks happen before any
/// external process. The locked sibling identities are observed before their
/// APIs execute.
pub fn prepare_h7_interop(request: H7InteropRequest<'_>) -> Result<H7InteropBuild, H7InteropError> {
    let artifact = request
        .graph
        .artifact(request.artifact)
        .ok_or(H7InteropError::UnknownArtifact(request.artifact))?;
    let cortex_m = is_cortex_m_static_import_artifact(artifact);
    let is_library = matches!(
        artifact.kind,
        BuildArtifactKind::StaticLibrary | BuildArtifactKind::SharedLibrary
    );
    if artifact.kind == BuildArtifactKind::Object {
        return Err(H7InteropError::UnsupportedArtifactKind(artifact.kind));
    }
    let certified_triple = if cortex_m {
        crate::CORTEX_M_STATIC_IMPORT_TARGET
    } else {
        crate::CERTIFIED_INTEROP_TARGETS
            .iter()
            .copied()
            .find(|promoted| *promoted == artifact.target.as_str())
            .ok_or_else(|| H7InteropError::UnsupportedTarget(artifact.target.as_str().to_owned()))?
    };
    if !matches!(
        artifact.optimize,
        BuildOptimizeMode::Debug | BuildOptimizeMode::ReleaseSafe
    ) {
        return Err(H7InteropError::UnsupportedOptimize(artifact.optimize));
    }
    let graph_errors = request.graph.validate();
    if !graph_errors.is_empty() {
        return Err(H7InteropError::InvalidGraph(graph_errors.len()));
    }
    let c_imports: Vec<_> = request.graph.c_imports_for(request.artifact).collect();
    if c_imports.is_empty() {
        return Err(H7InteropError::MissingCImport);
    }
    if is_library && !cortex_m {
        if let Some(c_import) = c_imports.iter().find(|c_import| c_import.overlay.is_none()) {
            return Err(H7InteropError::LibraryImportWithoutContract(
                c_import.alias.clone(),
            ));
        }
    }
    let is_multi = c_imports.len() > 1;
    let mut seen_aliases = BTreeSet::new();
    for c_import in &c_imports {
        if !seen_aliases.insert(c_import.alias.as_str()) {
            return Err(H7InteropError::DuplicateCImportAlias(
                c_import.alias.clone(),
            ));
        }
    }
    if is_multi && cortex_m {
        return Err(H7InteropError::CortexMProviderPolicy);
    }
    if is_multi && c_imports.iter().any(|c_import| c_import.overlay.is_none()) {
        return Err(H7InteropError::MultipleCImports);
    }
    if request
        .graph
        .artifact_inputs_for(request.artifact)
        .any(|input| matches!(input, BuildArtifactInput::GeneratedFile(_)))
    {
        return Err(H7InteropError::ExistingGeneratedInputs);
    }

    let package_root = canonical_directory(request.package_root, "package root")?;
    let temporary_parent = preflight_temporary_parent(request.temporary_parent)?;
    let default_compiler = canonical_regular_file(request.compiler, "compiler")?;
    let revisions = compiled_component_revisions();
    let policy = strict_compile_only_policy(temporary_parent)?;

    let analyze_one =
        |c_import: &fol_build::BuildCImportAttachment| -> Result<AnalyzedCImport, H7InteropError> {
            let provider_kind = c_import.provider_kind;
            if cortex_m
                && (provider_kind != BuildCImportProviderKind::Static
                    || !c_import.provider_dependencies.is_empty()
                    || !c_import.library_paths.is_empty()
                    || c_import.sysroot.is_some()
                    || c_import.system_headers.is_some()
                    || c_import.overlay.is_none())
            {
                return Err(H7InteropError::CortexMProviderPolicy);
            }
            if provider_kind == BuildCImportProviderKind::Dynamic
                && (artifact.fol_model == fol_build::BuildArtifactFolModel::Core
                    || certified_triple.contains("musl"))
            {
                return Err(H7InteropError::UnsupportedTarget(format!(
                "provider_kind = \"dynamic\" requires a hosted dynamically-linked target, not '{certified_triple}'"
            )));
            }
            let overlay = c_import.overlay.clone();
            let bound_manifest = if cortex_m {
                let path = fol_abi::import_manifest_path(&package_root, &c_import.alias);
                let text = std::fs::read_to_string(&path).map_err(|source| H7InteropError::Io {
                    role: "bound import manifest",
                    path: path.clone(),
                    source,
                })?;
                Some(fol_abi::ImportManifest::parse(&text).map_err(|error| {
                    H7InteropError::InvalidBoundManifest {
                        path,
                        detail: error.to_string(),
                    }
                })?)
            } else {
                None
            };
            let import_package_root = match c_import.source_package_root.as_deref() {
                Some(root) => canonical_directory(Path::new(root), "dependency package root")?,
                None => package_root.clone(),
            };
            let resolved_override = request.resolved_imports.get(&c_import.alias);
            let header = match (
                c_import.header_pkg_config(),
                resolved_override.and_then(|o| o.header.as_deref()),
            ) {
                (Some(_), Some(resolved)) | (None, Some(resolved)) => {
                    canonical_regular_file(resolved, "header")?
                }
                (None, None) => canonical_package_file(
                    &import_package_root,
                    &import_package_root.join(&c_import.header),
                    "header",
                )?,
                (Some(_), None) => {
                    return Err(H7InteropError::InvalidPath {
                        role: "header",
                        path: PathBuf::from(&c_import.header),
                    })
                }
            };
            let resolved_for_alias = resolved_override
                .and_then(|o| o.provider.as_deref())
                .or_else(|| request.resolved_providers.get(&c_import.alias).copied())
                .or_else(|| (!is_multi).then_some(request.resolved_provider).flatten());
            let provider = match (
                c_import.provider_dependency_file().is_some()
                    || c_import.provider_pkg_config().is_some(),
                resolved_for_alias,
            ) {
                (true, Some(resolved)) | (false, Some(resolved)) => {
                    canonical_regular_file(resolved, "provider")?
                }
                (false, None) => canonical_package_file(
                    &import_package_root,
                    &import_package_root.join(&c_import.provider),
                    "provider",
                )?,
                (true, None) => {
                    return Err(H7InteropError::InvalidPath {
                        role: "provider",
                        path: PathBuf::from(&c_import.provider),
                    })
                }
            };
            let compiler = match request.compilers.get(&c_import.alias) {
                Some(path) => canonical_regular_file(path, "compiler")?,
                None => default_compiler.clone(),
            };
            let toolchain = CertifiedCToolchain::observe(
                &artifact.target,
                compiler.clone(),
                c_import.dialect.as_deref(),
            )?;
            let resolved_extra_headers =
                if let Some(resolved) = resolved_override.filter(|o| !o.extra_headers.is_empty()) {
                    resolved
                        .extra_headers
                        .iter()
                        .map(|path| canonical_regular_file(path, "extra header"))
                        .collect::<Result<Vec<_>, _>>()?
                } else {
                    c_import
                        .extra_headers
                        .iter()
                        .map(|path| {
                            if fol_build::pkg_config_header_reference(path).is_some() {
                                Err(H7InteropError::InvalidPath {
                                    role: "extra header",
                                    path: PathBuf::from(path),
                                })
                            } else {
                                canonical_package_file(
                                    &import_package_root,
                                    &import_package_root.join(path),
                                    "extra header",
                                )
                            }
                        })
                        .collect::<Result<Vec<_>, _>>()?
                };
            let mut search = crate::source::HeaderSearch {
                include_roots: c_import.include_roots.clone(),
                system_include_roots: c_import.system_include_roots.clone(),
                defines: c_import.defines.clone(),
                sysroot: c_import.sysroot.clone(),
                extra_headers: resolved_extra_headers,
            };
            if let Some(resolved_override) = resolved_override {
                for root_dir in &resolved_override.extra_system_include_roots {
                    if !search.system_include_roots.contains(root_dir) {
                        search.system_include_roots.push(root_dir.clone());
                    }
                }
                for def in &resolved_override.extra_defines {
                    if !search.defines.contains(def) {
                        search.defines.push(def.clone());
                    }
                }
            }
            match c_import.system_headers.as_deref() {
                None => {}
                Some("host") => search
                    .extend_from_compiler(&compiler)
                    .map_err(H7InteropError::Source)?,
                Some(other) => {
                    return Err(H7InteropError::UnknownSystemHeaders {
                        value: other.to_string(),
                    })
                }
            }
            let wanted: Option<BTreeSet<String>> = overlay
                .as_ref()
                .map(|overlay| overlay.routines().map(|r| r.symbol.clone()).collect());
            let loader_symbols: BTreeSet<String> = overlay
                .as_ref()
                .map(|overlay| {
                    overlay
                        .routines()
                        .filter(|r| r.loader.is_some())
                        .map(|r| r.symbol.clone())
                        .collect()
                })
                .unwrap_or_default();
            if let Some(first) = c_import.library_paths.first() {
                return Err(H7InteropError::LibrarySearchPathsUnsupported {
                    first: first.clone(),
                });
            }
            let opaque_handles: BTreeSet<String> = overlay
                .as_ref()
                .map(|overlay| {
                    overlay
                        .handles()
                        .filter(|domain| !domain.has_any_fields())
                        .map(|domain| domain.name.clone())
                        .collect()
                })
                .unwrap_or_default();
            let readable_records: BTreeSet<String> = overlay
                .as_ref()
                .map(|overlay| {
                    overlay
                        .handles()
                        .filter(|domain| domain.has_any_fields())
                        .filter_map(|domain| domain.record.clone())
                        .chain(overlay.routines().flat_map(|routine| {
                            routine.upcasts.iter().map(|upcast| upcast.derived.clone())
                        }))
                        .collect()
                })
                .unwrap_or_default();
            let (source, loader_decls, loader_ctx) = scan_complete_header_with_loaders(
                &import_package_root,
                &header,
                toolchain.target(),
                wanted.as_ref(),
                &loader_symbols,
                &opaque_handles,
                &readable_records,
                &search,
            )?;
            let resolved_dep_paths: Vec<PathBuf> = if !c_import.provider_dependencies.is_empty() {
                c_import
                    .provider_dependencies
                    .iter()
                    .map(|path| {
                        crate::source::named_file(&crate::source::resolve_against(
                            &import_package_root,
                            path,
                        ))
                        .map_err(H7InteropError::Source)
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else if let Some(override_deps) =
                resolved_override.and_then(|o| o.provider_dependencies.as_ref())
            {
                override_deps
                    .iter()
                    .map(|path| {
                        crate::source::named_file(&crate::source::resolve_against(
                            &import_package_root,
                            path,
                        ))
                        .map_err(H7InteropError::Source)
                    })
                    .collect::<Result<Vec<_>, _>>()?
            } else if matches!(
                provider_kind,
                BuildCImportProviderKind::Shared | BuildCImportProviderKind::Dynamic
            ) {
                crate::pkg_config::resolve_shared_dependencies(&provider, &compiler)
                    .map_err(H7InteropError::PkgConfig)?
            } else {
                Vec::new()
            };
            let mut native_inputs = vec![native_input_for(provider_kind, provider.clone())];
            for path in &resolved_dep_paths {
                native_inputs.push(NativeInput::DynamicLibraryPath(path.clone()));
            }
            let analysis_request =
                AnalysisRequest::try_new(&source, &native_inputs, policy.clone())?;
            let resolver = NativeResolver::new(
                NativeInspector::default(),
                ResolverConfiguration::new(
                    Vec::new(),
                    library_preference(provider_kind),
                    MAX_TRANSITIVE_NATIVE_DEPENDENCIES,
                )?,
            )?;
            let evidence = NativeAnalyzer::new(resolver)
                .certify(&analysis_request, toolchain.certification())?;
            let bundle = generate_raw_bindings(&source, &evidence)?;

            let mut linked = None;
            let mut smoke = None;
            match overlay.as_ref() {
                Some(overlay) => {
                    let (mut interface, pointees) =
                        crate::interface::project_imported_interface_with_loaders(
                            &c_import.alias,
                            artifact.target.clone(),
                            &source,
                            &bundle,
                            overlay,
                            capability_model(artifact.fol_model),
                            &loader_decls,
                            &loader_ctx,
                        )
                        .map_err(H7InteropError::ImportRejected)?;
                    let dynamic_soname = if provider_kind == BuildCImportProviderKind::Dynamic {
                        crate::interface::attach_dynamic_loader_routines(&mut interface);
                        Some(
                            crate::pkg_config::read_elf_soname(&provider)
                                .or_else(|| {
                                    provider
                                        .file_name()
                                        .map(|name| name.to_string_lossy().into_owned())
                                })
                                .unwrap_or_default(),
                        )
                    } else {
                        None
                    };
                    if bound_manifest
                        .as_ref()
                        .is_some_and(|manifest| manifest.interface != interface)
                    {
                        return Err(H7InteropError::FingerprintMismatch(
                            "bound and measured interfaces",
                        ));
                    }
                    linked = Some(crate::linked::link_import(
                        interface,
                        pointees,
                        &bundle,
                        dynamic_soname,
                    ));
                }
                None => {
                    smoke = Some((
                        smoke_symbol(&bundle)?,
                        crate::linked::artifact_paths(&bundle),
                    ));
                }
            }

            let source_fingerprint = source.source().fingerprint();
            let target_fingerprint = source.source().target_fingerprint();
            let evidence_fingerprint = evidence.package().fingerprint();
            let manifest = bundle.manifest();
            if evidence.package().source_fingerprint() != source_fingerprint
                || manifest.source_fingerprint() != source_fingerprint
            {
                return Err(H7InteropError::FingerprintMismatch("source"));
            }
            if evidence.package().target_fingerprint() != target_fingerprint
                || manifest.target_fingerprint() != target_fingerprint
                || bundle.projection().target_fingerprint() != target_fingerprint
                || bundle.link_plan().target_fingerprint() != target_fingerprint
            {
                return Err(H7InteropError::FingerprintMismatch("target"));
            }
            if manifest.evidence_fingerprint() != evidence_fingerprint {
                return Err(H7InteropError::FingerprintMismatch("evidence"));
            }
            let atoms = bundle.link_plan().atoms();
            let Some(RustLinkAtom::Artifact(linked_provider)) = atoms.first() else {
                return Err(H7InteropError::UnexpectedLinkPlan);
            };
            if atoms.len() != 1 + resolved_dep_paths.len()
                || !atoms
                    .iter()
                    .all(|atom| matches!(atom, RustLinkAtom::Artifact(_)))
                || linked_provider.kind() != expected_link_kind(provider_kind)
                || linked_provider.canonical_path() != provider
            {
                return Err(H7InteropError::UnexpectedLinkPlan);
            }
            let mut import_bundled_archive = None;
            if cortex_m {
                let bytes = std::fs::read(&provider).map_err(|source| H7InteropError::Io {
                    role: "provider",
                    path: provider.clone(),
                    source,
                })?;
                let digest = fol_abi::sha256(&bytes);
                if ArtifactFingerprint::from_content(&bytes)
                    != linked_provider.artifact_fingerprint()
                    || bound_manifest.as_ref().is_none_or(|manifest| {
                        manifest.provenance.provider_digest != fol_abi::format_sha256_hex(&digest)
                    })
                {
                    return Err(H7InteropError::FingerprintMismatch("provider bytes"));
                }
                import_bundled_archive = Some((provider, digest));
            }

            let report = H7InteropReport {
                triple: certified_triple,
                parc_revision: revisions.parc,
                linc_revision: revisions.linc,
                gerc_revision: revisions.gerc,
                source: source_fingerprint,
                target: target_fingerprint,
                evidence: evidence_fingerprint,
                generation: manifest.generation_fingerprint(),
                provider: linked_provider.artifact_fingerprint(),
            };
            Ok(AnalyzedCImport {
                bundled_archive: import_bundled_archive,
                report,
                linked,
                smoke,
            })
        };

    let analyzed: Vec<AnalyzedCImport> = if is_multi {
        let mut slots: Vec<Option<Result<AnalyzedCImport, H7InteropError>>> =
            (0..c_imports.len()).map(|_| None).collect();
        std::thread::scope(|scope| {
            let mut handles = Vec::with_capacity(c_imports.len());
            for c_import in &c_imports {
                let analyze_ref = &analyze_one;
                handles.push(scope.spawn(move || analyze_ref(c_import)));
            }
            for (slot, handle) in slots.iter_mut().zip(handles) {
                *slot = Some(
                    handle
                        .join()
                        .unwrap_or_else(|payload| std::panic::resume_unwind(payload)),
                );
            }
        });
        slots
            .into_iter()
            .map(|slot| slot.expect("every import slot populated"))
            .collect::<Result<Vec<_>, _>>()?
    } else {
        vec![analyze_one(c_imports[0])?]
    };

    let mut linked = fol_abi::LinkedImportSet::default();
    let mut reports = Vec::with_capacity(analyzed.len());
    for item in analyzed {
        linked.imports.extend(item.linked);
        if let Some((symbol, link_inputs)) = item.smoke {
            linked.smoke_symbol = Some(symbol);
            linked.smoke_link_inputs = link_inputs;
        }
        if let Some(archive) = item.bundled_archive {
            linked.bundled_archive = Some(archive);
        }
        reports.push(item.report);
    }

    Ok(H7InteropBuild { reports, linked })
}

fn canonical_directory(path: &Path, role: &'static str) -> Result<PathBuf, H7InteropError> {
    if !normalized_absolute(path) {
        return Err(H7InteropError::InvalidPath {
            role,
            path: path.to_owned(),
        });
    }
    let canonical = std::fs::canonicalize(path).map_err(|source| H7InteropError::Io {
        role,
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_dir() {
        return Err(H7InteropError::InvalidPath {
            role,
            path: canonical,
        });
    }
    Ok(canonical)
}

fn canonical_package_file(
    package_root: &Path,
    path: &Path,
    role: &'static str,
) -> Result<PathBuf, H7InteropError> {
    if !normalized_absolute(path) {
        return Err(H7InteropError::InvalidPath {
            role,
            path: path.to_owned(),
        });
    }
    let canonical = std::fs::canonicalize(path).map_err(|source| H7InteropError::Io {
        role,
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_file() || !canonical.starts_with(package_root) {
        return Err(H7InteropError::InvalidPath {
            role,
            path: canonical,
        });
    }
    Ok(canonical)
}

fn canonical_regular_file(path: &Path, role: &'static str) -> Result<PathBuf, H7InteropError> {
    if !normalized_absolute(path) {
        return Err(H7InteropError::InvalidPath {
            role,
            path: path.to_owned(),
        });
    }
    let canonical = std::fs::canonicalize(path).map_err(|source| H7InteropError::Io {
        role,
        path: path.to_owned(),
        source,
    })?;
    if !canonical.is_file() {
        return Err(H7InteropError::InvalidPath {
            role,
            path: canonical,
        });
    }
    Ok(canonical)
}

fn normalized_absolute(path: &Path) -> bool {
    path.is_absolute()
        && path
            .components()
            .all(|component| matches!(component, Component::RootDir | Component::Normal(_)))
        && path.as_os_str() == path.components().collect::<PathBuf>().as_os_str()
}

#[derive(Debug)]
pub enum H7InteropError {
    UnknownArtifact(BuildArtifactId),
    UnsupportedArtifactKind(BuildArtifactKind),
    /// An import that names no routines is only linked and called once at the
    /// start of a program, which a library does not have.
    LibraryImportWithoutContract(String),
    UnsupportedTarget(String),
    UnsupportedOptimize(BuildOptimizeMode),
    InvalidGraph(usize),
    MissingCImport,
    CortexMProviderPolicy,
    InvalidBoundManifest {
        path: PathBuf,
        detail: String,
    },
    /// The import declares library search paths the certified analysis profile
    /// cannot use.
    LibrarySearchPathsUnsupported {
        first: String,
    },
    /// `system_headers` named a source this build does not know.
    UnknownSystemHeaders {
        value: String,
    },
    MultipleCImports,
    DuplicateCImportAlias(String),
    ExistingGeneratedInputs,
    InvalidPath {
        role: &'static str,
        path: PathBuf,
    },
    Io {
        role: &'static str,
        path: PathBuf,
        source: std::io::Error,
    },
    FingerprintMismatch(&'static str),
    UnexpectedLinkPlan,
    /// Selected declarations that cannot become callable FOL routines.
    ImportRejected(Vec<fol_abi::ImportRejection>),
    Toolchain(InteropToolchainError),
    PkgConfig(crate::pkg_config::PkgConfigError),
    Source(InteropSourceError),
    Policy(InteropAnalysisPolicyError),
    Contract(ContractError),
    Native(NativeError),
    Generation(GenerationError),
    Smoke(InteropSmokeError),
}

impl std::fmt::Display for H7InteropError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::UnknownArtifact(artifact) => write!(formatter, "unknown interop {artifact}"),
            Self::UnsupportedArtifactKind(kind) => {
                write!(formatter, "C interop needs an executable, a test, a static library or a shared library, not an artifact of kind {}", kind.label())
            }
            Self::LibraryImportWithoutContract(alias) => write!(
                formatter,
                "the C import '{alias}' of a library names no routines to call; list them in its 'routines'"
            ),
            Self::CortexMProviderPolicy => formatter.write_str(
                "Cortex-M imports require one annotated static archive, without shared dependencies, library search paths, a declared sysroot, or host headers",
            ),
            Self::InvalidBoundManifest { path, detail } => {
                write!(formatter, "bound import manifest '{}': {detail}", path.display())
            }
            Self::UnsupportedTarget(target) => write!(
                formatter,
                "H7 interop target is '{target}', expected one of {}",
                crate::CERTIFIED_INTEROP_TARGETS.join(", ")
            ),
            Self::UnsupportedOptimize(optimize) => write!(
                formatter,
                "H7 interop supports debug or release-safe, not {}",
                optimize.as_str()
            ),
            Self::InvalidGraph(count) => {
                write!(formatter, "H7 interop graph has {count} validation error(s)")
            }
            Self::MissingCImport => formatter.write_str(
                "H7 interop artifact has no authoritative C import attachment",
            ),
            Self::UnknownSystemHeaders { value } => write!(
                formatter,
                "system_headers = \"{value}\" is not a source this build knows; the only one is \
                 \"host\", which asks the C compiler for its own include roots and predefined \
                 macros"
            ),
            Self::LibrarySearchPathsUnsupported { first } => write!(
                formatter,
                "this import declares the library search path '{first}', which the certified \
                 analysis profile cannot use: it resolves exact paths only, and exact-path \
                 resolution refuses a search path as an input. A shared provider that carries \
                 dependencies of its own therefore cannot be imported yet; supply a static or \
                 object provider, or one whose dependencies are already resolved"
            ),
            Self::MultipleCImports => formatter.write_str(
                "multiple C imports on one artifact require inline contracts on every import",
            ),
            Self::DuplicateCImportAlias(alias) => write!(
                formatter,
                "artifact declares duplicate C import alias '{alias}'"
            ),
            Self::ExistingGeneratedInputs => formatter.write_str(
                "an artifact with a C import cannot have generated inputs",
            ),
            Self::InvalidPath { role, path } => write!(
                formatter,
                "H7 interop {role} is not a normalized absolute path with the required kind and containment: {}",
                path.display()
            ),
            Self::Io { role, path, source } => write!(
                formatter,
                "could not canonicalize H7 interop {role} {}: {source}",
                path.display()
            ),
            Self::FingerprintMismatch(layer) => {
                write!(formatter, "H7 interop {layer} fingerprint did not survive the pipeline")
            }
            Self::UnexpectedLinkPlan => formatter.write_str(
                "H7 interop expected exactly the selected object provider in the GERC link plan",
            ),
            Self::ImportRejected(rejections) => {
                writeln!(
                    formatter,
                    "{} selected declaration(s) cannot be imported:",
                    rejections.len()
                )?;
                for rejection in rejections {
                    writeln!(formatter, "  [{}] {rejection}", rejection.diagnostic_code())?;
                }
                Ok(())
            }
            Self::Toolchain(error) => write!(formatter, "{error}"),
            Self::PkgConfig(error) => write!(formatter, "{error}"),
            Self::Source(error) => write!(formatter, "{error}"),
            Self::Policy(error) => write!(formatter, "{error}"),
            Self::Contract(error) => write!(formatter, "invalid LINC request: {error}"),
            Self::Native(error) => write!(formatter, "LINC certification failed: {error}"),
            Self::Generation(error) => write!(formatter, "GERC generation failed: {error}"),
            Self::Smoke(error) => write!(formatter, "{error}"),
        }
    }
}

impl std::error::Error for H7InteropError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Toolchain(error) => Some(error),
            Self::Source(error) => Some(error),
            Self::Policy(error) => Some(error),
            Self::Contract(error) => Some(error),
            Self::Native(error) => Some(error),
            Self::Generation(error) => Some(error),
            Self::Smoke(error) => Some(error),
            _ => None,
        }
    }
}

macro_rules! from_error {
    ($source:ty, $variant:ident) => {
        impl From<$source> for H7InteropError {
            fn from(error: $source) -> Self {
                Self::$variant(error)
            }
        }
    };
}

from_error!(InteropToolchainError, Toolchain);
from_error!(InteropSourceError, Source);
from_error!(InteropAnalysisPolicyError, Policy);
from_error!(ContractError, Contract);
from_error!(NativeError, Native);
from_error!(GenerationError, Generation);
from_error!(InteropSmokeError, Smoke);

#[cfg(test)]
mod tests {
    use std::{
        fs,
        path::{Path, PathBuf},
        process::Command,
        sync::atomic::{AtomicU64, Ordering},
    };

    use fol_build::{
        BuildArtifactFolModel, BuildArtifactId, BuildArtifactKind, BuildCImportProviderKind,
        BuildGraph, BuildOptimizeMode,
    };

    use super::{prepare_h7_interop, H7InteropError, H7InteropRequest};

    static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(0);

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(label: &str) -> Self {
            let path = std::env::temp_dir().join(format!(
                "fol-interop-pipeline-{label}-{}-{}",
                std::process::id(),
                NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed)
            ));
            let _ = fs::remove_dir_all(&path);
            fs::create_dir_all(&path).expect("create interop pipeline scratch root");
            Self(path)
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    struct H7Fixture {
        _scratch: Scratch,
        package: PathBuf,
        temporary_parent: PathBuf,
    }

    impl H7Fixture {
        fn new(label: &str, header: &str, provider_source: &str) -> Self {
            let scratch = Scratch::new(label);
            let package = scratch.path().join("package");
            let native = package.join("native");
            let temporary_parent = scratch.path().join("probes");
            fs::create_dir_all(&native).expect("create interop native fixture directory");
            fs::create_dir_all(&temporary_parent).expect("create LINC temporary parent");
            fs::write(native.join("provider.h"), header).expect("write interop fixture header");
            fs::write(native.join("provider.c"), provider_source)
                .expect("write interop fixture provider source");
            Self {
                _scratch: scratch,
                package,
                temporary_parent,
            }
        }

        fn compile_provider(&self, gcc: &Path) {
            let output = Command::new(gcc)
                .env_clear()
                .current_dir(&self.package)
                .args(["-std=gnu17", "-m64", "-fPIC", "-c"])
                .arg("native/provider.c")
                .arg("-o")
                .arg("native/provider.o")
                .output()
                .expect("launch explicit GCC for interop provider fixture");
            assert!(
                output.status.success(),
                "GCC provider fixture compilation failed\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&output.stdout),
                String::from_utf8_lossy(&output.stderr),
            );
            assert!(self.package.join("native/provider.o").is_file());
        }
    }

    fn h7_graph(target: &str) -> (BuildGraph, BuildArtifactId) {
        let mut graph = BuildGraph::new();
        let artifact = graph.add_configured_artifact(
            BuildArtifactKind::Executable,
            "app",
            "src/main.fol",
            BuildArtifactFolModel::Core,
            fol_types::ResolvedTarget::resolve(target).unwrap(),
            BuildOptimizeMode::Debug,
        );
        graph
            .add_c_import(
                artifact,
                fol_build::BuildCImportDeclaration {
                    alias: "provider".to_string(),
                    header: "native/provider.h".to_string(),
                    provider: "native/provider.o".to_string(),
                    provider_kind: Some(BuildCImportProviderKind::Object),
                    ..fol_build::BuildCImportDeclaration::default()
                },
            )
            .unwrap();
        (graph, artifact)
    }

    fn explicit_gcc() -> Option<PathBuf> {
        let Some(supplied) = std::env::var_os("FOL_H7_GCC") else {
            fol_testkit::skip("interop pipeline stage test needs FOL_H7_GCC");
            return None;
        };
        let supplied = PathBuf::from(supplied);
        let canonical = fs::canonicalize(&supplied).unwrap_or_else(|error| {
            panic!(
                "could not canonicalize FOL_H7_GCC '{}': {error}",
                supplied.display()
            )
        });
        assert!(canonical.is_file(), "FOL_H7_GCC must be a regular file");
        Some(canonical)
    }

    #[test]
    fn unsupported_target_fails_before_any_path_or_tool_io() {
        let mut graph = BuildGraph::new();
        let artifact = graph.add_configured_artifact(
            BuildArtifactKind::Executable,
            "app",
            "src/main.fol",
            BuildArtifactFolModel::Core,
            fol_types::ResolvedTarget::resolve("aarch64-unknown-linux-gnu").unwrap(),
            BuildOptimizeMode::Debug,
        );
        let missing = Path::new("/definitely/missing/fol-h7-input");
        let request = H7InteropRequest::new(&graph, artifact, missing, missing, missing);

        let error = prepare_h7_interop(request).unwrap_err();

        assert!(matches!(error, H7InteropError::UnsupportedTarget(_)));
    }

    #[test]
    fn unsupported_optimization_fails_before_any_path_or_tool_io() {
        let mut graph = BuildGraph::new();
        let artifact = graph.add_configured_artifact(
            BuildArtifactKind::Executable,
            "app",
            "src/main.fol",
            BuildArtifactFolModel::Core,
            fol_types::ResolvedTarget::resolve(crate::CERTIFIED_INTEROP_TARGETS[0]).unwrap(),
            BuildOptimizeMode::ReleaseFast,
        );
        let missing = Path::new("/definitely/missing/fol-h7-input");
        let request = H7InteropRequest::new(&graph, artifact, missing, missing, missing);

        let error = prepare_h7_interop(request).unwrap_err();

        assert!(matches!(error, H7InteropError::UnsupportedOptimize(_)));
    }

    #[test]
    fn missing_package_is_reported() {
        let scratch = Scratch::new("missing-package");
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);
        let missing_package = scratch.path().join("missing-package");
        let missing_compiler = scratch.path().join("missing-gcc");
        let missing_temporary_parent = scratch.path().join("missing-probes");

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &missing_package,
            &missing_compiler,
            &missing_temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(
            error,
            H7InteropError::Io {
                role: "package root",
                ..
            }
        ));
    }

    #[test]
    fn missing_compiler_is_reported() {
        let fixture = H7Fixture::new(
            "missing-compiler",
            "int fol_h7_value(void);\n",
            "int fol_h7_value(void) { return 42; }\n",
        );
        fs::write(fixture.package.join("native/provider.o"), b"not reached")
            .expect("create canonical provider path");
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);
        let missing_compiler = fixture.package.join("missing-gcc");

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &missing_compiler,
            &fixture.temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(
            error,
            H7InteropError::Io {
                role: "compiler",
                ..
            }
        ));
    }

    #[test]
    fn missing_temporary_parent_is_reported() {
        let fixture = H7Fixture::new(
            "missing-temp",
            "int fol_h7_value(void);\n",
            "int fol_h7_value(void) { return 42; }\n",
        );
        fs::write(fixture.package.join("native/provider.o"), b"not reached")
            .expect("create canonical provider path");
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);
        let missing_compiler = fixture.package.join("missing-gcc");
        let missing_temporary_parent = fixture._scratch.path().join("missing-probes");

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &missing_compiler,
            &missing_temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(error, H7InteropError::Policy(_)));
    }

    #[test]
    fn target_failure_is_reported() {
        let scratch = Scratch::new("target");
        let (graph, artifact) = h7_graph("aarch64-unknown-linux-gnu");
        let missing = scratch.path().join("not-reached");

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph, artifact, &missing, &missing, &missing,
        ))
        .unwrap_err();

        assert!(matches!(error, H7InteropError::UnsupportedTarget(_)));
    }

    #[test]
    fn parc_failure_is_reported() {
        let Some(gcc) = explicit_gcc() else {
            return;
        };
        let fixture = H7Fixture::new(
            "parc",
            "_BitInt(17) fol_h7_value(_BitInt(17) value);\n",
            "int unrelated_provider(void) { return 1; }\n",
        );
        fixture.compile_provider(&gcc);
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &gcc,
            &fixture.temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(error, H7InteropError::Source(_)), "{error}");
    }

    #[test]
    fn linc_failure_is_reported() {
        let Some(gcc) = explicit_gcc() else {
            return;
        };
        let fixture = H7Fixture::new(
            "linc",
            "int fol_h7_value(void);\n",
            "int unrelated_provider(void) { return 1; }\n",
        );
        fixture.compile_provider(&gcc);
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &gcc,
            &fixture.temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(error, H7InteropError::Native(_)), "{error}");
    }

    #[test]
    fn gerc_failure_is_reported() {
        let Some(gcc) = explicit_gcc() else {
            return;
        };
        let fixture = H7Fixture::new(
            "gerc",
            "extern _Thread_local int fol_h7_tls;\nint fol_h7_value(void);\n",
            "_Thread_local int fol_h7_tls = 42;\nint fol_h7_value(void) { return fol_h7_tls; }\n",
        );
        fixture.compile_provider(&gcc);
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);

        let error = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &gcc,
            &fixture.temporary_parent,
        ))
        .unwrap_err();

        assert!(matches!(error, H7InteropError::Generation(_)), "{error}");
    }

    #[test]
    fn a_successful_pipeline_names_the_symbol_and_its_object() {
        let Some(gcc) = explicit_gcc() else {
            return;
        };
        let fixture = H7Fixture::new(
            "success",
            "int fol_h7_value(void);\n",
            "int fol_h7_value(void) { return 42; }\n",
        );
        fixture.compile_provider(&gcc);
        let (graph, artifact) = h7_graph(crate::CERTIFIED_INTEROP_TARGETS[0]);

        let build = prepare_h7_interop(H7InteropRequest::new(
            &graph,
            artifact,
            &fixture.package,
            &gcc,
            &fixture.temporary_parent,
        ))
        .expect("the pipeline succeeds");

        let linked = build.linked_imports();
        assert_eq!(linked.smoke_symbol.as_deref(), Some("fol_h7_value"));
        assert_eq!(
            linked.smoke_link_inputs,
            [fixture.package.join("native/provider.o")]
        );
    }

    #[test]
    fn bind_c_preserves_const_through_typedef_c_string_and_unwraps_typedef_buffer() {
        let Some(gcc) = explicit_gcc() else {
            return;
        };
        let header = "typedef const char ro_char;\n\
                      typedef const unsigned char *ro_bytes;\n\
                      void take_str(ro_char *s);\n\
                      int sum_buf(ro_bytes data, unsigned long len);\n";
        let source = "typedef const char ro_char;\n\
                      typedef const unsigned char *ro_bytes;\n\
                      void take_str(ro_char *s) { (void)s; }\n\
                      int sum_buf(ro_bytes data, unsigned long len) {\n\
                          int acc = 0;\n\
                          for (unsigned long i = 0; i < len; ++i) acc += data[i];\n\
                          return acc;\n\
                      }\n";
        let fixture = H7Fixture::new("typedef_const_and_buf", header, source);
        fixture.compile_provider(&gcc);

        let mut str_spec = fol_abi::RoutineSpec {
            error: Some("infallible".to_string()),
            ..Default::default()
        };
        str_spec.strings.insert("s".to_string());
        let buf_spec = fol_abi::RoutineSpec {
            error: Some("infallible".to_string()),
            buffer: Some(vec!["data".to_string()]),
            buffer_length: Some(vec!["len".to_string()]),
            ..Default::default()
        };
        let mut builder = fol_abi::AnnotationOverlayBuilder::new();
        builder
            .add_routine("take_str", str_spec)
            .expect("add take_str");
        builder
            .add_routine("sum_buf", buf_spec)
            .expect("add sum_buf");
        let overlay = builder.build().expect("valid overlay");

        let manifest = crate::bind_c(crate::BindCRequest {
            alias: "typed_api",
            target: fol_types::ResolvedTarget::resolve(crate::CERTIFIED_INTEROP_TARGETS[0])
                .expect("certified target"),
            package_root: &fixture.package,
            header: &fixture.package.join("native/provider.h"),
            provider: &fixture.package.join("native/provider.o"),
            provider_kind: BuildCImportProviderKind::Object,
            overlay: Some(&overlay),
            compiler: &gcc,
            temporary_parent: &fixture.temporary_parent,
            model: fol_abi::CapabilityModel::Memo,
            search: crate::HeaderSearch::default(),
            dialect: None,
            library_paths: &[],
            provider_dependencies: &[],
        })
        .expect("typedef const char string and typedef buffer should bind");

        let take_str = manifest
            .interface
            .routines
            .iter()
            .find(|r| r.symbol == "take_str")
            .expect("take_str routine");
        assert_eq!(
            manifest.interface.types.get(take_str.parameters[0].type_id),
            Some(&fol_abi::AbiType::CString {
                mutability: fol_abi::AbiMutability::Const,
            })
        );

        let sum_buf = manifest
            .interface
            .routines
            .iter()
            .find(|r| r.symbol == "sum_buf")
            .expect("sum_buf routine");
        assert!(matches!(
            manifest.interface.types.get(sum_buf.parameters[0].type_id),
            Some(fol_abi::AbiType::BorrowedSlice {
                mutability: fol_abi::AbiMutability::Const,
                ..
            })
        ));
    }
}
