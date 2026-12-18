//! One ordered native link plan.
//!
//! Before this, native link inputs lived as loose declarations on a graph
//! artifact -- library paths and link directives that nothing outside
//! `fol-build` ever read. This module resolves every kind of link handle into
//! a single ordered sequence, validates it, and renders it as structured
//! compiler arguments.
//!
//! Two rules shape the whole module. Order is significant and repetition is
//! meaningful, so nothing here deduplicates or sorts atoms: a static link
//! genuinely needs an archive twice sometimes, and dependents must precede
//! providers. And arguments are emitted as separate argv items, never as a
//! concatenated flag string -- a path containing a space or a comma must not
//! be able to split itself into two arguments.

use crate::native::{NativeArtifactKind, NativeLinkMode};
use std::collections::BTreeMap;
use std::ffi::OsString;

/// Where a link input came from.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum LinkAtomOrigin {
    /// An artifact produced by this build graph.
    LocalArtifact { artifact: String },
    /// An artifact produced by a dependency package.
    DependencyArtifact { package: String, artifact: String },
    /// A file named exactly by the build program.
    ExactFile,
    /// A library resolved by name through the system linker.
    SystemLibrary,
}

/// One resolved link input.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct NativeLinkAtom {
    pub origin: LinkAtomOrigin,
    /// The library or file name, without target decoration.
    pub name: String,
    /// The exact path, for everything except a by-name system library.
    pub path: Option<String>,
    pub kind: NativeArtifactKind,
    pub mode: NativeLinkMode,
    /// The target this input was produced for. `None` for a by-name system
    /// library, which the linker resolves against the target sysroot.
    pub target: Option<fol_types::ResolvedTarget>,
    /// Content digest, when the producer supplied one.
    pub digest: Option<String>,
}

impl NativeLinkAtom {
    /// A system library resolved by name.
    pub fn system_library(name: impl Into<String>, mode: NativeLinkMode) -> Self {
        Self {
            origin: LinkAtomOrigin::SystemLibrary,
            name: name.into(),
            path: None,
            kind: match mode {
                NativeLinkMode::Static => NativeArtifactKind::StaticLibrary,
                NativeLinkMode::Dynamic => NativeArtifactKind::SharedLibrary,
            },
            mode,
            target: None,
            digest: None,
        }
    }

    /// An artifact this graph produced.
    pub fn local_artifact(
        artifact: impl Into<String>,
        path: impl Into<String>,
        kind: NativeArtifactKind,
        target: fol_types::ResolvedTarget,
    ) -> Self {
        let artifact = artifact.into();
        Self {
            origin: LinkAtomOrigin::LocalArtifact {
                artifact: artifact.clone(),
            },
            name: artifact,
            path: Some(path.into()),
            kind,
            mode: match kind {
                NativeArtifactKind::SharedLibrary => NativeLinkMode::Dynamic,
                _ => NativeLinkMode::Static,
            },
            target: Some(target),
            digest: None,
        }
    }
}

/// What a dependency package exports for linking.
///
/// Section 4.5 requires a dependency handle to carry more than a name: without
/// the exact role path, the target it was built for, and a content digest, a
/// consumer cannot tell whether the archive it is about to link is the right
/// one or even the right architecture.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct DependencyArtifactExport {
    pub package: String,
    pub artifact: String,
    pub kind: NativeArtifactKind,
    /// The directory the producer's outputs live under.
    pub producer_root: String,
    /// Path of the produced role, relative to `producer_root`.
    pub role_path: String,
    pub target: fol_types::ResolvedTarget,
    pub content_digest: String,
    /// How the dependency was obtained: a registry name, a path, a revision.
    pub provenance: String,
    /// Native requirements this export passes on to whoever links it.
    pub transitive_interface: Vec<NativeLinkAtom>,
}

impl DependencyArtifactExport {
    /// The exact path the role names: `role_path` under `producer_root`.
    pub fn exact_path(&self) -> String {
        std::path::Path::new(&self.producer_root)
            .join(&self.role_path)
            .display()
            .to_string()
    }

    /// Check that the role is a file of the exported kind inside its producer.
    pub fn validate_role(&self) -> Result<std::path::PathBuf, LinkPlanError> {
        validate_role_path(
            &self.package,
            std::path::Path::new(&self.producer_root),
            &self.role_path,
            self.kind,
        )
    }

    pub fn as_atom(&self) -> NativeLinkAtom {
        NativeLinkAtom {
            origin: LinkAtomOrigin::DependencyArtifact {
                package: self.package.clone(),
                artifact: self.artifact.clone(),
            },
            name: self.artifact.clone(),
            path: Some(self.exact_path()),
            kind: self.kind,
            mode: match self.kind {
                NativeArtifactKind::SharedLibrary => NativeLinkMode::Dynamic,
                _ => NativeLinkMode::Static,
            },
            target: Some(self.target.clone()),
            digest: Some(self.content_digest.clone()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkPlanErrorKind {
    /// An artifact links itself.
    SelfLink,
    /// Artifacts link in a cycle.
    LinkCycle,
    /// An input the linker cannot consume as declared: an executable, a
    /// directory, or a file whose bytes are another kind than declared.
    IncompatibleArtifactKind,
    /// An input was built for a different target.
    TargetMismatch,
    /// An input's object format does not match the target's.
    ObjectFormatMismatch,
    /// A link input that cannot be resolved to a place on disk: an artifact
    /// the graph does not contain, a package-owned search path that is
    /// absolute or leaves its package, or a dependency role path that is
    /// absolute, leaves its producer, or names no file.
    MissingRole,
    /// Two inputs provide the same library name.
    DuplicateProvider,
    /// An Apple framework outside a promoted Apple lane.
    FrameworkNotSupported,
    /// A Windows import library outside a promoted MSVC or MinGW lane.
    ImportLibraryNotSupported,
    /// A C import declares its provider only for a target other than the one
    /// being built.
    MissingProvider,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkPlanError {
    pub kind: LinkPlanErrorKind,
    pub message: String,
}

impl LinkPlanError {
    pub fn new(kind: LinkPlanErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
        }
    }
}

impl LinkPlanErrorKind {
    /// The diagnostic code for this kind, one per kind so `fol code explain`
    /// can say what each one means.
    pub const fn code(&self) -> &'static str {
        match self {
            Self::SelfLink => "F2001",
            Self::LinkCycle => "F2002",
            Self::IncompatibleArtifactKind => "F2003",
            Self::TargetMismatch => "F2004",
            Self::ObjectFormatMismatch => "F2005",
            Self::MissingRole => "F2006",
            Self::DuplicateProvider => "F2007",
            Self::FrameworkNotSupported => "F2008",
            Self::ImportLibraryNotSupported => "F2009",
            Self::MissingProvider => "F2010",
        }
    }
}

impl fol_diagnostics::ToDiagnostic for LinkPlanError {
    fn to_diagnostic(&self) -> fol_diagnostics::Diagnostic {
        fol_diagnostics::Diagnostic::error(self.kind.code(), &self.message)
    }
}

impl std::fmt::Display for LinkPlanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for LinkPlanError {}

/// The ordered native inputs for one artifact.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NativeLinkPlan {
    /// The artifact this plan links.
    pub artifact: String,
    pub target: fol_types::ResolvedTarget,
    /// Ordered: dependents precede the providers they need, and declaration
    /// order is preserved among siblings.
    pub atoms: Vec<NativeLinkAtom>,
    /// Directories to search, in declaration order.
    pub search_paths: Vec<String>,
    /// The installed file name a shared library records as its own identity.
    ///
    /// `None` for every other product kind. Without it a consumer records
    /// whatever path it happened to link through, so linking by absolute path
    /// bakes a build-machine path into the consumer.
    pub soname: Option<String>,
}

impl NativeLinkPlan {
    pub fn new(artifact: impl Into<String>, target: fol_types::ResolvedTarget) -> Self {
        Self {
            artifact: artifact.into(),
            target,
            atoms: Vec::new(),
            search_paths: Vec::new(),
            soname: None,
        }
    }

    /// Record the installed name a shared library carries as its identity.
    pub fn set_soname(&mut self, name: impl Into<String>) {
        self.soname = Some(name.into());
    }

    pub fn push(&mut self, atom: NativeLinkAtom) {
        self.atoms.push(atom);
    }

    pub fn push_search_path(&mut self, path: impl Into<String>) {
        self.search_paths.push(path.into());
    }

    /// Every check that must pass before a linker runs.
    pub fn validate(&self) -> Vec<LinkPlanError> {
        let mut errors = Vec::new();
        errors.extend(self.validate_no_self_link());
        errors.extend(self.validate_kinds());
        errors.extend(self.validate_targets());
        errors.extend(self.validate_promoted_lanes());
        errors.extend(self.validate_unique_providers());
        errors
    }

    fn validate_no_self_link(&self) -> Vec<LinkPlanError> {
        self.atoms
            .iter()
            .filter(|atom| {
                matches!(
                    &atom.origin,
                    LinkAtomOrigin::LocalArtifact { artifact } if *artifact == self.artifact
                )
            })
            .map(|_| {
                LinkPlanError::new(
                    LinkPlanErrorKind::SelfLink,
                    format!("artifact '{}' links against itself", self.artifact),
                )
            })
            .collect()
    }

    fn validate_kinds(&self) -> Vec<LinkPlanError> {
        self.atoms
            .iter()
            .filter(|atom| atom.kind == NativeArtifactKind::Header)
            .map(|atom| {
                LinkPlanError::new(
                    LinkPlanErrorKind::IncompatibleArtifactKind,
                    format!(
                        "'{}' is a header and cannot be a link input to '{}'",
                        atom.name, self.artifact
                    ),
                )
            })
            .collect()
    }

    fn validate_targets(&self) -> Vec<LinkPlanError> {
        let mut errors = Vec::new();
        for atom in &self.atoms {
            let Some(target) = &atom.target else {
                // A by-name system library is resolved by the linker against
                // the target sysroot, so it carries no target of its own.
                continue;
            };
            if target != &self.target {
                errors.push(LinkPlanError::new(
                    LinkPlanErrorKind::TargetMismatch,
                    format!(
                        "'{}' was built for {} and cannot link into '{}', which targets {}",
                        atom.name,
                        target.rust_target_triple(),
                        self.artifact,
                        self.target.rust_target_triple()
                    ),
                ));
                continue;
            }
        }
        errors
    }

    /// What the declared checks cannot see: whether each input file actually is
    /// what the graph says it is.
    ///
    /// `validate_targets` rejects an atom whose target differs, so by the time
    /// two atoms agree on a target they agree on an object format by
    /// construction -- comparing the declared formats there could never fail.
    /// Finding a mislabelled archive means reading it, which needs I/O and so
    /// lives here rather than in the pure `validate`.
    ///
    /// A file that cannot be identified is not an error: the plan carries
    /// inputs this is not the judge of, and a linker that disagrees will say
    /// so with more context than a guess here would.
    pub fn validate_native_inputs(&self) -> Vec<LinkPlanError> {
        self.atoms
            .iter()
            .filter_map(|atom| {
                let path = atom.path.as_deref()?;
                check_native_file(
                    &atom.name,
                    std::path::Path::new(path),
                    &self.artifact,
                    &self.target,
                )
            })
            .collect()
    }

    /// Framework and import-library inputs stay rejected until their sibling
    /// lanes are promoted, per section 16.3.
    fn validate_promoted_lanes(&self) -> Vec<LinkPlanError> {
        let mut errors = Vec::new();
        for atom in &self.atoms {
            if atom.name.starts_with("framework:") {
                errors.push(LinkPlanError::new(
                    LinkPlanErrorKind::FrameworkNotSupported,
                    format!(
                        "'{}' is an Apple framework, and no Apple lane is promoted; \
                         frameworks are rejected on the certified targets",
                        atom.name
                    ),
                ));
            }
            let is_import_library = atom
                .path
                .as_deref()
                .is_some_and(|path| path.ends_with(".lib") || path.ends_with(".imp.lib"));
            if is_import_library && self.target.tier() != fol_types::TargetTier::Certified {
                errors.push(LinkPlanError::new(
                    LinkPlanErrorKind::ImportLibraryNotSupported,
                    format!(
                        "'{}' is a Windows import library, and no MSVC or MinGW lane is \
                         promoted",
                        atom.name
                    ),
                ));
            }
        }
        errors
    }

    /// Two inputs providing the same library name is ambiguous: which one wins
    /// depends on link order, and the answer is not what the author wrote down.
    fn validate_unique_providers(&self) -> Vec<LinkPlanError> {
        let mut providers: BTreeMap<
            &str,
            (
                &LinkAtomOrigin,
                Option<&str>,
                NativeLinkMode,
                NativeArtifactKind,
            ),
        > = BTreeMap::new();
        let mut errors = Vec::new();
        for atom in &self.atoms {
            let descriptor = (&atom.origin, atom.path.as_deref(), atom.mode, atom.kind);
            if let Some(first) = providers.get(atom.name.as_str()) {
                if *first != descriptor {
                    errors.push(LinkPlanError::new(
                        LinkPlanErrorKind::DuplicateProvider,
                        format!(
                            "'{}' is provided by two different sources ({:?} and {:?}); \
                             which one wins would depend on link order",
                            atom.name, first, descriptor
                        ),
                    ));
                }
                continue;
            }
            providers.insert(atom.name.as_str(), descriptor);
        }
        errors
    }

    /// The plan as structured compiler arguments.
    ///
    /// Every element is its own argv item. Nothing is concatenated into a flag
    /// string, so a path containing a space or a comma cannot split itself into
    /// two arguments -- which is how raw-flag concatenation goes wrong.
    pub fn to_rustc_args(&self) -> Vec<OsString> {
        let mut args: Vec<OsString> = Vec::new();
        // The flag and its value stay two `-Wl` items rather than one comma
        // list, so a name is never split on a comma it contains.
        if let Some(soname) = &self.soname {
            let flag = match self.target.object_format() {
                fol_types::ObjectFormat::Elf => Some("-Wl,-soname"),
                fol_types::ObjectFormat::MachO => Some("-Wl,-install_name"),
                // PE has no equivalent: a DLL's identity is its file name.
                fol_types::ObjectFormat::Pe | fol_types::ObjectFormat::Wasm => None,
            };
            if let Some(flag) = flag {
                args.push(OsString::from("-C"));
                args.push(OsString::from(format!("link-arg={flag}")));
                args.push(OsString::from("-C"));
                args.push(OsString::from(format!("link-arg=-Wl,{soname}")));
            }
        }
        for path in &self.search_paths {
            args.push(OsString::from("-L"));
            args.push(OsString::from(format!("native={path}")));
        }
        for atom in &self.atoms {
            match (&atom.origin, &atom.path) {
                // An exact file is passed to the linker as a path, because
                // `-l` would resolve by name and could find a different file.
                (LinkAtomOrigin::SystemLibrary, _) => {
                    let kind = match atom.mode {
                        NativeLinkMode::Static => "static",
                        NativeLinkMode::Dynamic => "dylib",
                    };
                    args.push(OsString::from("-l"));
                    args.push(OsString::from(format!("{kind}={}", atom.name)));
                }
                (_, Some(path)) => {
                    args.push(OsString::from("-C"));
                    let mut arg = OsString::from("link-arg=");
                    arg.push(path);
                    args.push(arg);
                }
                (_, None) => {
                    args.push(OsString::from("-l"));
                    args.push(OsString::from(atom.name.clone()));
                }
            }
        }
        args
    }

    /// The fingerprint contribution of this plan.
    ///
    /// Link order is part of it, because two plans with the same atoms in a
    /// different order can produce different binaries.
    pub fn fingerprint_rendering(&self) -> String {
        let mut rendered = String::new();
        rendered.push_str(self.target.rust_target_triple());
        rendered.push('\n');
        if let Some(soname) = &self.soname {
            rendered.push_str("soname:");
            rendered.push_str(soname);
            rendered.push('\n');
        }
        for path in &self.search_paths {
            rendered.push_str("L:");
            rendered.push_str(path);
            rendered.push('\n');
        }
        for atom in &self.atoms {
            rendered.push_str(&format!(
                "{:?}|{}|{:?}|{:?}|{}\n",
                atom.origin,
                atom.name,
                atom.kind,
                atom.mode,
                atom.digest.as_deref().unwrap_or("-")
            ));
        }
        rendered
    }
}

/// Order a set of artifacts so every dependent precedes its providers.
///
/// A static link resolves left to right, so an archive must appear after
/// whatever needs its symbols. Declaration order is preserved among artifacts
/// that do not depend on one another, so the plan is reproducible.
pub fn order_artifact_ids_before_providers(
    root: crate::graph::BuildArtifactId,
    links: &BTreeMap<crate::graph::BuildArtifactId, Vec<crate::graph::BuildArtifactId>>,
    labels: &BTreeMap<crate::graph::BuildArtifactId, String>,
) -> Result<Vec<crate::graph::BuildArtifactId>, LinkPlanError> {
    let mut ordered: Vec<crate::graph::BuildArtifactId> = Vec::new();
    let mut visiting: Vec<crate::graph::BuildArtifactId> = Vec::new();

    fn visit(
        id: crate::graph::BuildArtifactId,
        links: &BTreeMap<crate::graph::BuildArtifactId, Vec<crate::graph::BuildArtifactId>>,
        labels: &BTreeMap<crate::graph::BuildArtifactId, String>,
        ordered: &mut Vec<crate::graph::BuildArtifactId>,
        visiting: &mut Vec<crate::graph::BuildArtifactId>,
    ) -> Result<(), LinkPlanError> {
        if visiting.contains(&id) {
            let chain = visiting
                .iter()
                .map(|seen| {
                    labels
                        .get(seen)
                        .cloned()
                        .unwrap_or_else(|| seen.to_string())
                })
                .collect::<Vec<_>>()
                .join(" -> ");
            let label = labels.get(&id).cloned().unwrap_or_else(|| id.to_string());
            return Err(LinkPlanError::new(
                LinkPlanErrorKind::LinkCycle,
                format!("artifacts link in a cycle: {chain} -> {label}"),
            ));
        }
        if ordered.contains(&id) {
            return Ok(());
        }
        visiting.push(id);
        ordered.push(id);
        for provider in links.get(&id).map(Vec::as_slice).unwrap_or_default() {
            visit(*provider, links, labels, ordered, visiting)?;
        }
        visiting.pop();
        Ok(())
    }

    visit(root, links, labels, &mut ordered, &mut visiting)?;
    Ok(ordered)
}

pub fn order_dependents_before_providers(
    root: &str,
    links: &BTreeMap<String, Vec<String>>,
) -> Result<Vec<String>, LinkPlanError> {
    let mut ordered: Vec<String> = Vec::new();
    let mut visiting: Vec<String> = Vec::new();

    fn visit(
        name: &str,
        links: &BTreeMap<String, Vec<String>>,
        ordered: &mut Vec<String>,
        visiting: &mut Vec<String>,
    ) -> Result<(), LinkPlanError> {
        // The in-progress check comes first. Checking `ordered` first would
        // return early on a back-edge, because a node is pushed there before
        // its providers are visited -- so a cycle would look like a node
        // already handled.
        if visiting.iter().any(|seen| seen == name) {
            return Err(LinkPlanError::new(
                LinkPlanErrorKind::LinkCycle,
                format!(
                    "artifacts link in a cycle: {} -> {name}",
                    visiting.join(" -> ")
                ),
            ));
        }
        if ordered.iter().any(|seen| seen == name) {
            return Ok(());
        }
        visiting.push(name.to_string());
        ordered.push(name.to_string());
        for provider in links.get(name).map(Vec::as_slice).unwrap_or_default() {
            visit(provider, links, ordered, visiting)?;
        }
        visiting.pop();
        Ok(())
    }

    visit(root, links, &mut ordered, &mut visiting)?;
    Ok(ordered)
}

/// What a native file's own bytes say it is.
///
/// The declared-metadata checks cannot catch a mislabelled input: an atom
/// whose target differs is already rejected, so by the time two atoms agree on
/// a target they agree on an object format by construction. The only way to
/// find an archive that is not what the graph says it is, is to look at it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeFileFacts {
    pub format: fol_types::ObjectFormat,
    /// `None` when the format carries no architecture FOL models, or when the
    /// architecture is one FOL has no target for.
    pub arch: Option<fol_types::TargetArch>,
    /// The raw ELF `e_machine`, which still names an architecture FOL has no
    /// target for.
    pub elf_machine: Option<u16>,
    elf_class_and_encoding: Option<(u8, u8)>,
    /// The link-input kind the bytes record, when the format records one.
    pub kind: Option<NativeArtifactKind>,
}

/// Read a native input's headers and say what it is.
///
/// `None` for a file that is not a native object, archive, or shared library,
/// and for one that cannot be read. Neither is an error here: this reports what
/// it can identify, and the caller decides what an unidentifiable input means.
pub fn inspect_native_file(path: &std::path::Path) -> Option<NativeFileFacts> {
    inspect_reader(&mut std::fs::File::open(path).ok()?)
}

#[cfg(test)]
fn inspect_bytes(bytes: &[u8]) -> Option<NativeFileFacts> {
    inspect_reader(&mut std::io::Cursor::new(bytes))
}

fn inspect_reader<R: std::io::Read + std::io::Seek>(reader: &mut R) -> Option<NativeFileFacts> {
    let mut header = [0u8; 64];
    let read = read_up_to(reader, &mut header)?;
    if header[..read].starts_with(b"!<arch>\n") {
        return inspect_archive(reader).map(|facts| NativeFileFacts {
            kind: Some(NativeArtifactKind::StaticLibrary),
            ..facts
        });
    }
    inspect_header(&header[..read])
}

/// An archive's format is its members' format, read from the first object.
///
/// `ar` leads with index members for the linker -- the GNU symbol table and
/// long-name table, the BSD `__.SYMDEF` -- so those are skipped. A
/// mixed-architecture archive is not something a linker accepts either, so the
/// first object is enough.
fn inspect_archive<R: std::io::Read + std::io::Seek>(reader: &mut R) -> Option<NativeFileFacts> {
    use std::io::SeekFrom;

    let mut offset = 8u64;
    loop {
        reader.seek(SeekFrom::Start(offset)).ok()?;
        let mut header = [0u8; 60];
        reader.read_exact(&mut header).ok()?;
        if &header[58..60] != b"`\n" {
            return None;
        }
        let size: u64 = std::str::from_utf8(&header[48..58])
            .ok()?
            .trim()
            .parse()
            .ok()?;
        let mut name = header[..16].trim_ascii_end().to_vec();
        // A BSD long name follows the header and counts toward the size.
        let mut skipped = 0u64;
        if let Some(length) = name.strip_prefix(b"#1/") {
            skipped = std::str::from_utf8(length).ok()?.parse().ok()?;
            name = vec![0u8; usize::try_from(skipped).ok()?];
            reader.read_exact(&mut name).ok()?;
        }
        let index =
            matches!(name.as_slice(), b"/" | b"//" | b"/SYM64/") || name.starts_with(b"__.SYMDEF");
        if !index {
            reader.seek(SeekFrom::Start(offset + 60 + skipped)).ok()?;
            let mut member = [0u8; 64];
            let read = read_up_to(reader, &mut member)?;
            if let Some(facts) = inspect_header(&member[..read]) {
                return Some(facts);
            }
        }
        offset += 60 + size + size % 2;
    }
}

fn inspect_header(bytes: &[u8]) -> Option<NativeFileFacts> {
    if bytes.starts_with(b"\x7fELF") {
        let machine = elf_u16(bytes, 18);
        return Some(NativeFileFacts {
            format: fol_types::ObjectFormat::Elf,
            arch: machine.and_then(|machine| match machine {
                0x3e => Some(fol_types::TargetArch::X86_64),
                0xb7 => Some(fol_types::TargetArch::Aarch64),
                _ => None,
            }),
            elf_machine: machine,
            elf_class_and_encoding: bytes.get(4).copied().zip(bytes.get(5).copied()),
            kind: elf_u16(bytes, 16).and_then(|e_type| match e_type {
                1 => Some(NativeArtifactKind::Object),
                3 => Some(NativeArtifactKind::SharedLibrary),
                _ => None,
            }),
        });
    }
    let format = if bytes.starts_with(b"MZ") {
        fol_types::ObjectFormat::Pe
    } else if [
        [0xfeu8, 0xed, 0xfa, 0xce],
        [0xce, 0xfa, 0xed, 0xfe],
        [0xfe, 0xed, 0xfa, 0xcf],
        [0xcf, 0xfa, 0xed, 0xfe],
    ]
    .iter()
    .any(|magic| bytes.starts_with(magic))
    {
        fol_types::ObjectFormat::MachO
    } else {
        return None;
    };
    Some(NativeFileFacts {
        format,
        arch: None,
        elf_machine: None,
        elf_class_and_encoding: None,
        kind: None,
    })
}

/// A two-byte ELF header field, in the byte order EI_DATA (byte 5) names.
fn elf_u16(bytes: &[u8], offset: usize) -> Option<u16> {
    let field = [*bytes.get(offset)?, *bytes.get(offset + 1)?];
    Some(match *bytes.get(5)? {
        2 => u16::from_be_bytes(field),
        _ => u16::from_le_bytes(field),
    })
}

/// Fill as much of `buffer` as the reader has; a short file is not an error.
fn read_up_to<R: std::io::Read>(reader: &mut R, buffer: &mut [u8]) -> Option<usize> {
    let mut filled = 0;
    while filled < buffer.len() {
        match reader.read(&mut buffer[filled..]).ok()? {
            0 => break,
            read => filled += read,
        }
    }
    Some(filled)
}

/// Compare one native file's bytes with the target that links it.
///
/// `subject` names the input as the message should, quotes included. `None`
/// when the file agrees or cannot be identified: a linker that disagrees with
/// an unidentified file says so with more context than a guess here would.
pub fn check_native_file(
    subject: &str,
    path: &std::path::Path,
    consumer: &str,
    target: &fol_types::ResolvedTarget,
) -> Option<LinkPlanError> {
    let facts = inspect_native_file(path)?;
    if facts.format != target.object_format() {
        return Some(LinkPlanError::new(
            LinkPlanErrorKind::ObjectFormatMismatch,
            format!(
                "{subject} is {:?} on disk, and '{consumer}' needs {:?} for {}",
                facts.format,
                target.object_format(),
                target.rust_target_triple()
            ),
        ));
    }
    let built_for = match (facts.arch, facts.elf_machine) {
        (None, Some(0x28)) if target.supports_freestanding_c_archive() => {
            // EM_ARM covers multiple instruction sets and PCS variants.
            // Only class and byte order are checked at this header boundary.
            if facts.elf_class_and_encoding == Some((1, 1)) {
                return None;
            }
            "non-little-endian-ELF32 ARM".to_string()
        }
        (Some(arch), _) if arch == target.arch() => return None,
        (Some(arch), _) => format!("{arch:?}"),
        (None, Some(machine)) => format!("ELF machine {machine:#x}"),
        (None, None) => return None,
    };
    Some(LinkPlanError::new(
        LinkPlanErrorKind::TargetMismatch,
        format!(
            "{subject} is built for {built_for} on disk, and '{consumer}' targets {} ({:?})",
            target.rust_target_triple(),
            target.arch()
        ),
    ))
}

fn kind_label(kind: NativeArtifactKind) -> &'static str {
    match kind {
        NativeArtifactKind::Header => "a header",
        NativeArtifactKind::Object => "an object file",
        NativeArtifactKind::StaticLibrary => "a static library",
        NativeArtifactKind::SharedLibrary => "a shared library",
    }
}

/// Resolve a role path a producer exports, holding it inside the producer.
///
/// The role is relative to `producer_root`: the rule `validate_search_path`
/// applies to a package-owned search path. Two further checks need the file
/// itself -- a symlink that leaves the root, and bytes that are not the kind
/// the role is exported as. Returns the canonical path on success.
pub fn validate_role_path(
    producer: &str,
    producer_root: &std::path::Path,
    role_path: &str,
    kind: NativeArtifactKind,
) -> Result<std::path::PathBuf, LinkPlanError> {
    let refuse = |kind_error: LinkPlanErrorKind, detail: String| {
        LinkPlanError::new(
            kind_error,
            format!("'{producer}' exports the role path '{role_path}', which {detail}"),
        )
    };
    let missing = |detail: &str| refuse(LinkPlanErrorKind::MissingRole, detail.to_string());
    let candidate = std::path::Path::new(role_path);
    if role_path.trim().is_empty() {
        return Err(missing("is empty"));
    }
    if candidate.is_absolute() {
        return Err(missing(
            "is absolute; a role path is relative to the package that produces it",
        ));
    }
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Err(missing("leaves the package that produces it"));
    }
    let root = producer_root
        .canonicalize()
        .map_err(|_| missing("belongs to a package root that does not exist"))?;
    let resolved = root
        .join(candidate)
        .canonicalize()
        .map_err(|_| missing("does not exist"))?;
    if !resolved.starts_with(&root) {
        return Err(refuse(
            LinkPlanErrorKind::MissingRole,
            format!(
                "resolves through a symlink to '{}', outside the package that produces it",
                resolved.display()
            ),
        ));
    }
    let wrong_kind = |detail: String| refuse(LinkPlanErrorKind::IncompatibleArtifactKind, detail);
    if !resolved.is_file() {
        let entry = if resolved.is_dir() {
            "directory"
        } else {
            "special file"
        };
        return Err(wrong_kind(format!(
            "is a {entry}, not {}",
            kind_label(kind)
        )));
    }
    if kind == NativeArtifactKind::Header {
        return Ok(resolved);
    }
    match inspect_native_file(&resolved) {
        // An archive whose members are not objects FOL reads is still an
        // archive.
        None if kind == NativeArtifactKind::StaticLibrary
            && std::fs::File::open(&resolved)
                .ok()
                .and_then(|mut file| {
                    let mut magic = [0u8; 8];
                    read_up_to(&mut file, &mut magic).map(|read| magic[..read] == *b"!<arch>\n")
                })
                .unwrap_or(false) =>
        {
            Ok(resolved)
        }
        None => Err(wrong_kind(format!(
            "is declared {} and is not an object, archive, or shared library on disk",
            kind_label(kind)
        ))),
        Some(NativeFileFacts {
            kind: Some(actual), ..
        }) if actual != kind => Err(wrong_kind(format!(
            "is declared {} and is {} on disk",
            kind_label(kind),
            kind_label(actual)
        ))),
        Some(_) => Ok(resolved),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target(spelling: &str) -> fol_types::ResolvedTarget {
        fol_types::ResolvedTarget::resolve(spelling).expect("a table target should resolve")
    }

    fn plan() -> NativeLinkPlan {
        NativeLinkPlan::new("app", target("x86_64-unknown-linux-gnu"))
    }

    /// A package-owned search path that leaves the package is refused.
    ///
    /// The origin is why this can be decided at all: by the time a path
    /// becomes `-L native=<path>` it is a bare string with no owner attached.
    #[test]
    fn a_package_search_path_may_not_leave_the_package() {
        use crate::native::{NativeLibraryPath, NativeSearchPathOrigin};

        for escaping in ["../outside/lib", "lib/../../outside", "/absolute/lib"] {
            let error = super::validate_search_path(
                "app",
                &NativeLibraryPath {
                    origin: NativeSearchPathOrigin::PackageRoot,
                    relative_path: escaping.to_string(),
                },
            )
            .unwrap_or_else(|| panic!("{escaping} should be refused"));
            assert!(
                error.message.contains(escaping),
                "the refusal should quote the path: {}",
                error.message
            );
        }
    }

    /// An ordinary package-relative path is accepted.
    #[test]
    fn a_contained_package_search_path_is_accepted() {
        use crate::native::{NativeLibraryPath, NativeSearchPathOrigin};

        for contained in ["lib", "native/lib", "build/x86_64/lib"] {
            assert!(
                super::validate_search_path(
                    "app",
                    &NativeLibraryPath {
                        origin: NativeSearchPathOrigin::PackageRoot,
                        relative_path: contained.to_string(),
                    },
                )
                .is_none(),
                "{contained} should be accepted"
            );
        }
    }

    /// A system search path is exempt: an SDK is not inside the package, which
    /// is the same reason angled include roots are exempt on the header side.
    #[test]
    fn a_system_search_path_may_live_anywhere() {
        use crate::native::{NativeLibraryPath, NativeSearchPathOrigin};

        for outside in ["/opt/sdk/lib", "../elsewhere"] {
            assert!(
                super::validate_search_path(
                    "app",
                    &NativeLibraryPath {
                        origin: NativeSearchPathOrigin::System,
                        relative_path: outside.to_string(),
                    },
                )
                .is_none(),
                "{outside} should be accepted as a system path"
            );
        }
    }

    /// The magic bytes of each format FOL has a target for.
    #[test]
    fn native_files_are_identified_by_their_bytes() {
        use super::inspect_bytes;
        use fol_types::{ObjectFormat, TargetArch};

        // A little-endian 64-bit x86-64 ELF header prefix: magic, EI_CLASS,
        // EI_DATA, then e_machine 0x3e at offset 18.
        let mut elf = vec![0u8; 32];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[18] = 0x3e;
        let facts = inspect_bytes(&elf).expect("an ELF header is identifiable");
        assert_eq!(facts.format, ObjectFormat::Elf);
        assert_eq!(facts.arch, Some(TargetArch::X86_64));

        // The same header claiming aarch64.
        elf[18] = 0xb7;
        assert_eq!(
            inspect_bytes(&elf).expect("still ELF").arch,
            Some(TargetArch::Aarch64)
        );

        assert_eq!(
            inspect_bytes(b"MZ\x90\x00").expect("PE").format,
            ObjectFormat::Pe
        );
        assert_eq!(
            inspect_bytes(&[0xcf, 0xfa, 0xed, 0xfe])
                .expect("Mach-O")
                .format,
            ObjectFormat::MachO
        );
        assert!(inspect_bytes(b"not an object file").is_none());
    }

    /// An archive is identified by its first member, not by its own magic.
    #[test]
    fn an_archive_is_identified_through_its_first_member() {
        use super::inspect_bytes;
        use fol_types::{ObjectFormat, TargetArch};

        let mut archive = b"!<arch>\n".to_vec();
        archive.extend(ar_member("core.o/", &elf_header(1, 0x3e)));

        let facts = inspect_bytes(&archive).expect("an archive is identifiable");
        assert_eq!(facts.format, ObjectFormat::Elf);
        assert_eq!(facts.arch, Some(TargetArch::X86_64));
        assert_eq!(facts.kind, Some(NativeArtifactKind::StaticLibrary));
    }

    /// The check that could not fire before: an input whose bytes disagree with
    /// the target it is being linked into.
    #[test]
    fn an_input_whose_bytes_are_the_wrong_format_is_rejected() {
        let scratch = std::env::temp_dir().join(format!(
            "fol-link-inspect-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&scratch).expect("scratch");

        // A PE object handed to an ELF link.
        let intruder = scratch.join("libwrong.a");
        std::fs::write(&intruder, b"MZ\x90\x00padding").expect("write");

        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "wrong".to_string(),
            intruder.display().to_string(),
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));

        let errors = plan.validate_native_inputs();
        let _ = std::fs::remove_dir_all(&scratch);

        assert_eq!(errors.len(), 1, "expected one rejection: {errors:?}");
        assert_eq!(errors[0].kind, LinkPlanErrorKind::ObjectFormatMismatch);
        assert!(
            errors[0].message.contains("on disk"),
            "the message should say the evidence came from the file: {}",
            errors[0].message
        );
    }

    /// One `ar` member: a 60-byte header, the data, and the pad to even.
    fn ar_member(name: &str, data: &[u8]) -> Vec<u8> {
        let header = format!(
            "{name:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            "0",
            "0",
            "0",
            "644",
            data.len()
        );
        assert_eq!(header.len(), 60);
        let mut bytes = header.into_bytes();
        bytes.extend_from_slice(data);
        if data.len() % 2 == 1 {
            bytes.push(b'\n');
        }
        bytes
    }

    /// A little-endian ELF64 header of type `e_type` for `machine`.
    fn elf_header(e_type: u16, machine: u16) -> Vec<u8> {
        let mut elf = vec![0u8; 64];
        elf[..4].copy_from_slice(b"\x7fELF");
        elf[4] = 2;
        elf[5] = 1;
        elf[16..18].copy_from_slice(&e_type.to_le_bytes());
        elf[18..20].copy_from_slice(&machine.to_le_bytes());
        elf
    }

    fn inspect_scratch(label: &str, bytes: &[u8]) -> (fol_testkit::TempFixture, String) {
        let scratch = fol_testkit::TempFixture::new(label);
        std::fs::create_dir_all(scratch.path()).expect("scratch");
        let path = scratch.path().join("libinput.a");
        std::fs::write(&path, bytes).expect("write");
        let path = path.display().to_string();
        (scratch, path)
    }

    /// An archive `ar` wrote leads with its symbol index, so the first object
    /// is the second member; an aarch64 one is still refused for x86_64.
    #[test]
    fn an_archive_is_identified_past_its_symbol_index() {
        let mut archive = b"!<arch>\n".to_vec();
        archive.extend(ar_member("/", b"\0\0\0\x01\0\0\0\x50prov_triple\0"));
        archive.extend(ar_member("prov.o/", &elf_header(1, 0xb7)));
        let (_scratch, path) = inspect_scratch("fol_link_symtab", &archive);

        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "prov",
            path,
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));
        let errors = plan.validate_native_inputs();
        assert_eq!(errors.len(), 1, "expected one rejection: {errors:?}");
        assert_eq!(errors[0].kind, LinkPlanErrorKind::TargetMismatch);
        assert!(
            errors[0].message.contains("Aarch64"),
            "{}",
            errors[0].message
        );
    }

    /// An ELF machine FOL has no target for is still not the target's.
    #[test]
    fn an_elf_machine_without_a_fol_target_is_a_mismatch() {
        let (_scratch, path) = inspect_scratch("fol_link_i386", &elf_header(1, 0x03));

        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "prov",
            path,
            NativeArtifactKind::Object,
            target("x86_64-unknown-linux-gnu"),
        ));
        let errors = plan.validate_native_inputs();
        assert_eq!(errors.len(), 1, "expected one rejection: {errors:?}");
        assert_eq!(errors[0].kind, LinkPlanErrorKind::TargetMismatch);
        assert!(errors[0].message.contains("0x3"), "{}", errors[0].message);
    }

    #[test]
    fn arm_family_is_eligible_for_thumb_abi_inspection_only_with_elf32le() {
        let thumb = target("thumbv7em-none-eabi");
        let hosted = target("x86_64-unknown-linux-gnu");
        let mut arm = elf_header(1, 0x28);
        let (_wrong_class, wrong) = inspect_scratch("fol_arm_elf64", &arm);
        assert!(check_native_file("input", wrong.as_ref(), "thumb", &thumb).is_some());
        arm[4] = 1;
        let (_arm, arm_path) = inspect_scratch("fol_arm_elf32le", &arm);
        assert!(check_native_file("input", arm_path.as_ref(), "thumb", &thumb).is_none());
        assert!(check_native_file("input", arm_path.as_ref(), "linux", &hosted).is_some());
        arm[5] = 2;
        arm[16..18].copy_from_slice(&1u16.to_be_bytes());
        arm[18..20].copy_from_slice(&0x28u16.to_be_bytes());
        let (_wrong_endian, wrong) = inspect_scratch("fol_arm_elf32be", &arm);
        assert!(check_native_file("input", wrong.as_ref(), "thumb", &thumb).is_some());
    }

    /// An input the inspector cannot identify is not an error: the plan carries
    /// inputs this is not the judge of.
    #[test]
    fn an_unidentifiable_input_is_left_alone() {
        let scratch = std::env::temp_dir().join(format!(
            "fol-link-unknown-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("clock")
                .as_nanos()
        ));
        std::fs::create_dir_all(&scratch).expect("scratch");
        let opaque = scratch.join("libopaque.a");
        std::fs::write(&opaque, b"something else entirely").expect("write");

        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "opaque".to_string(),
            opaque.display().to_string(),
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));
        let errors = plan.validate_native_inputs();
        let _ = std::fs::remove_dir_all(&scratch);
        assert!(errors.is_empty(), "{errors:?}");
    }

    /// A shared library names itself; nothing else does.
    ///
    /// Without this a consumer records whatever spelling it linked through, so
    /// linking by absolute path bakes a build-machine path into the consumer.
    #[test]
    fn a_shared_library_plan_sets_its_soname() {
        let mut plan = plan();
        plan.set_soname("libapp.so");
        let args = plan.to_rustc_args();

        let position = args
            .iter()
            .position(|arg| arg == &OsString::from("link-arg=-Wl,-soname"))
            .expect("the soname flag should be present");
        assert_eq!(args[position - 1], OsString::from("-C"));
        assert_eq!(args[position + 1], OsString::from("-C"));
        assert_eq!(args[position + 2], OsString::from("link-arg=-Wl,libapp.so"));
    }

    /// Runtime lookup is not bought with an rpath nobody was told about.
    #[test]
    fn no_plan_injects_an_rpath() {
        let mut plan = plan();
        plan.set_soname("libapp.so");
        plan.push_search_path("/build/lib");
        plan.push(NativeLinkAtom::local_artifact(
            "core".to_string(),
            "libcore.a".to_string(),
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));

        for arg in plan.to_rustc_args() {
            let rendered = arg.to_string_lossy().into_owned();
            assert!(
                !rendered.contains("rpath"),
                "the link plan injected an rpath: {rendered}"
            );
        }
    }

    /// An executable or a static archive has no self-identity to record.
    #[test]
    fn only_a_shared_library_gets_a_soname() {
        assert!(plan()
            .to_rustc_args()
            .iter()
            .all(|arg| !arg.to_string_lossy().contains("soname")));
    }

    /// PE has no SONAME equivalent: a DLL's identity is its file name, so
    /// asking the linker for one would be an error rather than a no-op.
    #[test]
    fn a_windows_target_gets_no_soname_flag() {
        let mut plan = NativeLinkPlan::new("app", target("x86_64-pc-windows-gnu"));
        plan.set_soname("app.dll");
        assert!(plan
            .to_rustc_args()
            .iter()
            .all(|arg| !arg.to_string_lossy().contains("soname")));
    }

    /// The soname changes the produced file, so it must change the fingerprint.
    #[test]
    fn the_soname_is_part_of_the_fingerprint() {
        let bare = plan();
        let mut named = plan();
        named.set_soname("libapp.so");
        assert_ne!(bare.fingerprint_rendering(), named.fingerprint_rendering());
    }

    #[test]
    fn a_well_formed_plan_reports_nothing() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "core",
            "build/libcore.a",
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));
        plan.push(NativeLinkAtom::system_library(
            "ssl",
            NativeLinkMode::Dynamic,
        ));
        assert_eq!(plan.validate(), Vec::new());
    }

    #[test]
    fn an_artifact_may_not_link_itself() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "app",
            "build/libapp.a",
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));
        assert!(plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::SelfLink));
    }

    /// A wrong-target archive must fail before the linker, where the error is
    /// about FOL's own plan rather than a confusing `ld` message.
    #[test]
    fn a_wrong_target_input_fails_before_the_linker() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "core",
            "build/libcore.a",
            NativeArtifactKind::StaticLibrary,
            target("aarch64-unknown-linux-gnu"),
        ));
        let errors = plan.validate();
        assert!(errors
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::TargetMismatch));
        assert!(errors[0].message.contains("aarch64-unknown-linux-gnu"));
    }

    #[test]
    fn a_header_is_not_a_link_input() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::local_artifact(
            "api",
            "include/api.h",
            NativeArtifactKind::Header,
            target("x86_64-unknown-linux-gnu"),
        ));
        assert!(plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::IncompatibleArtifactKind));
    }

    #[test]
    fn an_apple_framework_fails_on_the_certified_lane() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::system_library(
            "framework:Metal",
            NativeLinkMode::Dynamic,
        ));
        let errors = plan.validate();
        assert!(errors
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::FrameworkNotSupported));
        assert!(errors[0].message.contains("no Apple lane is promoted"));
    }

    #[test]
    fn a_windows_import_library_fails_until_its_lane_is_promoted() {
        let mut plan = NativeLinkPlan::new("app", target("x86_64-pc-windows-msvc"));
        plan.push(NativeLinkAtom::local_artifact(
            "core",
            "build/core.lib",
            NativeArtifactKind::StaticLibrary,
            target("x86_64-pc-windows-msvc"),
        ));
        assert!(plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::ImportLibraryNotSupported));
    }

    /// Two sources for one library name is ambiguous; a repeated identical atom
    /// is not, because a static link legitimately needs one twice.
    #[test]
    fn two_providers_of_one_name_conflict_but_a_repeat_does_not() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::system_library(
            "ssl",
            NativeLinkMode::Dynamic,
        ));
        plan.push(NativeLinkAtom::system_library(
            "ssl",
            NativeLinkMode::Dynamic,
        ));
        assert!(
            !plan
                .validate()
                .iter()
                .any(|error| error.kind == LinkPlanErrorKind::DuplicateProvider),
            "a repeated identical atom is meaningful, not a duplicate provider"
        );

        plan.push(NativeLinkAtom::local_artifact(
            "ssl",
            "build/libssl.a",
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));
        assert!(plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::DuplicateProvider));
    }

    #[test]
    fn dependents_precede_providers_in_a_multi_level_closure() {
        let mut links = BTreeMap::new();
        links.insert("app".to_string(), vec!["mid".to_string()]);
        links.insert("mid".to_string(), vec!["base".to_string()]);

        let order = order_dependents_before_providers("app", &links).unwrap();
        assert_eq!(order, vec!["app", "mid", "base"]);
    }

    #[test]
    fn a_link_cycle_is_rejected() {
        let mut links = BTreeMap::new();
        links.insert("a".to_string(), vec!["b".to_string()]);
        links.insert("b".to_string(), vec!["a".to_string()]);

        let error =
            order_dependents_before_providers("a", &links).expect_err("a cycle should be rejected");
        assert_eq!(error.kind, LinkPlanErrorKind::LinkCycle);
    }

    /// Ordering is stable across runs, or the build is not reproducible.
    #[test]
    fn link_order_is_deterministic() {
        let mut links = BTreeMap::new();
        links.insert(
            "app".to_string(),
            vec!["alpha".to_string(), "beta".to_string()],
        );
        let first = order_dependents_before_providers("app", &links).unwrap();
        let second = order_dependents_before_providers("app", &links).unwrap();
        assert_eq!(first, second);
        assert_eq!(first, vec!["app", "alpha", "beta"]);
    }

    /// Arguments are separate argv items. A concatenated flag string would let
    /// a path containing a space split itself into two arguments.
    #[test]
    fn arguments_are_structured_never_concatenated() {
        let mut plan = plan();
        plan.push_search_path("/opt/lib with space");
        plan.push(NativeLinkAtom::system_library(
            "ssl",
            NativeLinkMode::Dynamic,
        ));
        plan.push(NativeLinkAtom::local_artifact(
            "core",
            "/build/lib with space/libcore.a",
            NativeArtifactKind::StaticLibrary,
            target("x86_64-unknown-linux-gnu"),
        ));

        let args = plan.to_rustc_args();
        assert_eq!(args[0], OsString::from("-L"));
        assert_eq!(args[1], OsString::from("native=/opt/lib with space"));
        assert_eq!(args[2], OsString::from("-l"));
        assert_eq!(args[3], OsString::from("dylib=ssl"));
        assert_eq!(args[4], OsString::from("-C"));
        assert_eq!(
            args[5],
            OsString::from("link-arg=/build/lib with space/libcore.a")
        );
        // The space stayed inside one argument rather than splitting it.
        assert_eq!(args.len(), 6);
    }

    #[test]
    fn a_static_system_library_asks_for_static_linkage() {
        let mut plan = plan();
        plan.push(NativeLinkAtom::system_library("z", NativeLinkMode::Static));
        assert_eq!(
            plan.to_rustc_args(),
            vec![OsString::from("-l"), OsString::from("static=z")]
        );
    }

    /// Link order reaches the fingerprint: two plans with the same atoms in a
    /// different order can produce different binaries.
    #[test]
    fn link_order_changes_the_fingerprint() {
        let alpha = NativeLinkAtom::system_library("alpha", NativeLinkMode::Dynamic);
        let beta = NativeLinkAtom::system_library("beta", NativeLinkMode::Dynamic);

        let mut first = plan();
        first.push(alpha.clone());
        first.push(beta.clone());

        let mut second = plan();
        second.push(beta);
        second.push(alpha);

        assert_ne!(
            first.fingerprint_rendering(),
            second.fingerprint_rendering()
        );
    }

    /// A dependency export carries what a consumer needs to trust it.
    #[test]
    fn a_dependency_export_carries_path_target_digest_and_provenance() {
        let export = DependencyArtifactExport {
            package: "logtiny".to_string(),
            artifact: "logtiny".to_string(),
            kind: NativeArtifactKind::StaticLibrary,
            producer_root: "/store/logtiny".to_string(),
            role_path: "lib/liblogtiny.a".to_string(),
            target: target("x86_64-unknown-linux-gnu"),
            content_digest: "0123456789abcdef".to_string(),
            provenance: "git+https://example.invalid/logtiny#abc123".to_string(),
            transitive_interface: vec![NativeLinkAtom::system_library(
                "m",
                NativeLinkMode::Dynamic,
            )],
        };

        let atom = export.as_atom();
        assert_eq!(
            atom.path.as_deref(),
            Some("/store/logtiny/lib/liblogtiny.a")
        );
        assert_eq!(atom.digest.as_deref(), Some("0123456789abcdef"));
        assert_eq!(
            atom.target.as_ref(),
            Some(&target("x86_64-unknown-linux-gnu"))
        );
        assert_eq!(
            atom.origin,
            LinkAtomOrigin::DependencyArtifact {
                package: "logtiny".to_string(),
                artifact: "logtiny".to_string(),
            }
        );
        // The interface it passes on is what its own consumers must also link.
        assert_eq!(export.transitive_interface.len(), 1);
    }

    /// A dependency-exported archive reaches the link command as its exact
    /// path, not as a `-l` name that could resolve to a different file.
    #[test]
    fn a_dependency_export_reaches_the_link_command_by_exact_path() {
        let export = DependencyArtifactExport {
            package: "logtiny".to_string(),
            artifact: "logtiny".to_string(),
            kind: NativeArtifactKind::StaticLibrary,
            producer_root: "/store/logtiny".to_string(),
            role_path: "lib/liblogtiny.a".to_string(),
            target: target("x86_64-unknown-linux-gnu"),
            content_digest: "0123456789abcdef".to_string(),
            provenance: "path+deps/logtiny".to_string(),
            transitive_interface: Vec::new(),
        };
        let mut plan = plan();
        plan.push(export.as_atom());

        assert!(plan.validate().is_empty());
        assert!(plan
            .to_rustc_args()
            .contains(&OsString::from("link-arg=/store/logtiny/lib/liblogtiny.a")));
    }
}

/// Reject a package-owned search path that leaves the package.
///
/// The origin is the whole point and it is lost downstream: by the time a path
/// becomes `-L native=<path>` it is a bare string, so containment has to be
/// decided here while `NativeSearchPathOrigin` still says who owns it. A
/// `System` root may be anywhere -- an SDK is not in the package -- but a
/// `PackageRoot` or `BuildRoot` path that escapes would let the accepted link
/// inputs change without the package's own fingerprint moving.
///
/// A pure string check rather than `canonicalize`: these paths are declared
/// relative to a root that may not exist yet when the plan is built, and a
/// directory that is absent is not the same failure as one that escapes.
fn validate_search_path(
    artifact: &str,
    path: &crate::native::NativeLibraryPath,
) -> Option<LinkPlanError> {
    use crate::native::NativeSearchPathOrigin;

    if matches!(path.origin, NativeSearchPathOrigin::System) {
        return None;
    }
    let candidate = std::path::Path::new(&path.relative_path);
    if candidate.is_absolute() {
        return Some(LinkPlanError::new(
            LinkPlanErrorKind::MissingRole,
            format!(
                "artifact '{artifact}' declares the absolute library search path '{}'; a \
                 package-owned path is relative to the package, and an absolute one describes \
                 this machine rather than this package",
                path.relative_path
            ),
        ));
    }
    if candidate
        .components()
        .any(|component| matches!(component, std::path::Component::ParentDir))
    {
        return Some(LinkPlanError::new(
            LinkPlanErrorKind::MissingRole,
            format!(
                "artifact '{artifact}' declares the library search path '{}', which leaves the \
                 package; declare it as a system search path if it is meant to",
                path.relative_path
            ),
        ));
    }
    None
}

/// Build the ordered link plan for one graph artifact.
///
/// Resolves every handle kind section 4.5 names: locally produced artifacts,
/// dependency exports, exact files, objects, and system libraries. Local
/// providers are ordered dependents-first, then the artifact's own directives
/// follow in declaration order.
pub fn resolve_link_plan(
    graph: &crate::graph::BuildGraph,
    artifact_id: crate::graph::BuildArtifactId,
    dependency_exports: &[DependencyArtifactExport],
) -> Result<NativeLinkPlan, LinkPlanError> {
    let Some(artifact) = graph.artifacts().get(artifact_id.index()) else {
        return Err(LinkPlanError::new(
            LinkPlanErrorKind::MissingRole,
            format!("artifact {artifact_id} is not in the graph"),
        ));
    };
    let mut plan = NativeLinkPlan::new(artifact.name.clone(), artifact.target.clone());
    if matches!(
        artifact.kind,
        crate::graph::BuildArtifactKind::SharedLibrary
    ) {
        plan.set_soname(artifact.target.shared_library_file_name(&artifact.name));
    }

    let mut links: BTreeMap<crate::graph::BuildArtifactId, Vec<crate::graph::BuildArtifactId>> =
        BTreeMap::new();
    let mut labels: BTreeMap<crate::graph::BuildArtifactId, String> = BTreeMap::new();
    for candidate in graph.artifacts() {
        labels.insert(candidate.id, candidate.name.clone());
        let providers: Vec<crate::graph::BuildArtifactId> =
            graph.artifact_links_for(candidate.id).collect();
        links.insert(candidate.id, providers);
    }
    for provider_id in order_artifact_ids_before_providers(artifact.id, &links, &labels)? {
        if provider_id == artifact.id {
            continue;
        }
        let Some(provider) = graph.artifacts().get(provider_id.index()) else {
            continue;
        };
        let kind = match provider.kind {
            crate::graph::BuildArtifactKind::StaticLibrary => NativeArtifactKind::StaticLibrary,
            crate::graph::BuildArtifactKind::SharedLibrary => NativeArtifactKind::SharedLibrary,
            crate::graph::BuildArtifactKind::Object => NativeArtifactKind::Object,
            _ => NativeArtifactKind::Header,
        };
        let file_name = match kind {
            NativeArtifactKind::StaticLibrary => provider.target.archive_file_name(&provider.name),
            NativeArtifactKind::SharedLibrary => {
                provider.target.shared_library_file_name(&provider.name)
            }
            NativeArtifactKind::Object => match provider.target.object_format() {
                fol_types::ObjectFormat::Pe => format!("{}.obj", provider.name),
                _ => format!("{}.o", provider.name),
            },
            _ => provider.name.clone(),
        };
        plan.push(NativeLinkAtom::local_artifact(
            provider.name.clone(),
            file_name,
            kind,
            provider.target.clone(),
        ));
    }

    for export in dependency_exports {
        export.validate_role()?;
        plan.push(export.as_atom());
        for inherited in &export.transitive_interface {
            plan.push(inherited.clone());
        }
    }

    for path in &artifact.library_paths {
        if let Some(error) = validate_search_path(&artifact.name, path) {
            return Err(error);
        }
        plan.push_search_path(path.relative_path.clone());
    }
    for directive in &artifact.link_inputs {
        match &directive.input {
            crate::native::NativeLinkInput::LibraryName(name) => {
                plan.push(NativeLinkAtom::system_library(name.clone(), directive.mode));
            }
            crate::native::NativeLinkInput::Artifact(definition) => {
                let candidate = std::path::Path::new(&definition.relative_path);
                if definition.relative_path.trim().is_empty()
                    || candidate.is_absolute()
                    || definition.relative_path.starts_with('/')
                    || definition.relative_path.starts_with('\\')
                    || (definition.relative_path.len() >= 2
                        && definition.relative_path.as_bytes()[1] == b':')
                    || candidate
                        .components()
                        .any(|component| matches!(component, std::path::Component::ParentDir))
                {
                    return Err(LinkPlanError::new(
                        LinkPlanErrorKind::MissingRole,
                        format!(
                            "artifact '{}' declares the exact file '{}', which leaves the package",
                            artifact.name, definition.relative_path
                        ),
                    ));
                }
                plan.push(NativeLinkAtom {
                    origin: LinkAtomOrigin::ExactFile,
                    name: definition.name.clone(),
                    path: Some(definition.relative_path.clone()),
                    kind: definition.kind,
                    mode: directive.mode,
                    target: Some(artifact.target.clone()),
                    digest: None,
                });
            }
        }
    }
    Ok(plan)
}

#[cfg(test)]
mod resolve_tests {
    use super::*;
    use crate::graph::{BuildArtifactKind, BuildGraph};

    fn target() -> fol_types::ResolvedTarget {
        fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").unwrap()
    }

    fn configured(
        graph: &mut BuildGraph,
        kind: BuildArtifactKind,
        name: &str,
    ) -> crate::graph::BuildArtifactId {
        graph.add_configured_artifact(
            kind,
            name,
            "src/lib.fol",
            crate::artifact::BuildArtifactFolModel::Memo,
            target(),
            crate::option::BuildOptimizeMode::Debug,
        )
    }

    /// An executable links a local static library, and the archive reaches the
    /// plan by its target-correct file name.
    #[test]
    fn an_executable_links_a_local_static_library() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let core = configured(&mut graph, BuildArtifactKind::StaticLibrary, "core");
        graph.add_artifact_link(app, core);

        let plan = resolve_link_plan(&graph, app, &[]).expect("the plan should resolve");
        assert!(plan.validate().is_empty());
        assert_eq!(plan.atoms.len(), 1);
        assert_eq!(plan.atoms[0].path.as_deref(), Some("libcore.a"));
    }

    /// A multi-level closure keeps dependents before providers.
    #[test]
    fn a_multi_level_static_closure_is_ordered() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let mid = configured(&mut graph, BuildArtifactKind::StaticLibrary, "mid");
        let base = configured(&mut graph, BuildArtifactKind::StaticLibrary, "base");
        graph.add_artifact_link(app, mid);
        graph.add_artifact_link(mid, base);

        let plan = resolve_link_plan(&graph, app, &[]).expect("the plan should resolve");
        let names: Vec<&str> = plan.atoms.iter().map(|atom| atom.name.as_str()).collect();
        assert_eq!(names, vec!["mid", "base"]);
    }

    /// A shared library consumes its direct dependencies.
    #[test]
    fn a_shared_library_consumes_its_direct_dependencies() {
        let mut graph = BuildGraph::new();
        let sdk = configured(&mut graph, BuildArtifactKind::SharedLibrary, "sdk");
        let core = configured(&mut graph, BuildArtifactKind::StaticLibrary, "core");
        graph.add_artifact_link(sdk, core);

        let plan = resolve_link_plan(&graph, sdk, &[]).expect("the plan should resolve");
        assert_eq!(plan.atoms[0].name, "core");
        assert!(plan.validate().is_empty());
    }

    /// Linking an executable is rejected rather than silently dropped.
    #[test]
    fn linking_an_executable_is_rejected() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let tool = configured(&mut graph, BuildArtifactKind::Executable, "tool");
        graph.add_artifact_link(app, tool);

        let plan = resolve_link_plan(&graph, app, &[]).expect("the plan should resolve");
        assert!(plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::IncompatibleArtifactKind));
    }

    /// A producer root holding `lib/liblogtiny.a`, an archive of one x86-64
    /// object, and `lib/logtiny.o`, that object on its own.
    fn producer() -> fol_testkit::TempFixture {
        let root = fol_testkit::TempFixture::new("fol_link_producer");
        std::fs::create_dir_all(root.path().join("lib")).expect("producer lib");
        let mut object = vec![0u8; 64];
        object[..4].copy_from_slice(b"\x7fELF");
        object[4] = 2;
        object[5] = 1;
        object[16] = 1;
        object[18] = 0x3e;
        let header = format!(
            "{:<16}{:<12}{:<6}{:<6}{:<8}{:<10}`\n",
            "logtiny.o/", "0", "0", "0", "644", 64
        );
        let mut archive = b"!<arch>\n".to_vec();
        archive.extend_from_slice(header.as_bytes());
        archive.extend_from_slice(&object);
        std::fs::write(root.path().join("lib/liblogtiny.a"), archive).expect("archive");
        std::fs::write(root.path().join("lib/logtiny.o"), object).expect("object");
        root
    }

    fn export(producer_root: &std::path::Path, role_path: &str) -> DependencyArtifactExport {
        DependencyArtifactExport {
            package: "logtiny".to_string(),
            artifact: "logtiny".to_string(),
            kind: NativeArtifactKind::StaticLibrary,
            producer_root: producer_root.display().to_string(),
            role_path: role_path.to_string(),
            target: target(),
            content_digest: "abc".to_string(),
            provenance: "path+deps/logtiny".to_string(),
            transitive_interface: vec![NativeLinkAtom::system_library(
                "m",
                NativeLinkMode::Dynamic,
            )],
        }
    }

    #[test]
    fn a_dependency_export_and_its_interface_both_reach_the_plan() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let producer = producer();
        let export = export(producer.path(), "lib/liblogtiny.a");

        let plan = resolve_link_plan(&graph, app, std::slice::from_ref(&export))
            .expect("the plan should resolve");
        let names: Vec<&str> = plan.atoms.iter().map(|atom| atom.name.as_str()).collect();
        assert_eq!(names, vec!["logtiny", "m"]);
        let exact = format!(
            "link-arg={}",
            producer.path().join("lib/liblogtiny.a").display()
        );
        assert!(plan.to_rustc_args().contains(&OsString::from(exact)));
    }

    /// A role path that is absolute, leaves its producer, or names no file is
    /// refused before the plan carries it to the linker.
    #[test]
    fn a_dependency_role_path_that_leaves_its_producer_is_refused() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let producer = producer();
        let outside = producer
            .path()
            .join("lib/liblogtiny.a")
            .display()
            .to_string();
        for (role, needle) in [
            (outside.as_str(), "absolute"),
            ("../elsewhere/liblogtiny.a", "leaves"),
            ("lib/libabsent.a", "does not exist"),
        ] {
            let error = resolve_link_plan(&graph, app, &[export(producer.path(), role)])
                .expect_err("the role path should be refused");
            assert_eq!(error.kind, LinkPlanErrorKind::MissingRole, "{role}");
            assert!(error.message.contains(needle), "{role}: {}", error.message);
            assert!(error.message.contains("logtiny"), "{}", error.message);
        }
    }

    /// A symlink inside the producer that points out of it is an escape.
    #[test]
    fn a_dependency_role_path_may_not_escape_through_a_symlink() {
        let producer = producer();
        let elsewhere = fol_testkit::TempFixture::new("fol_link_elsewhere");
        std::fs::create_dir_all(elsewhere.path()).expect("elsewhere");
        std::fs::copy(
            producer.path().join("lib/liblogtiny.a"),
            elsewhere.path().join("liblogtiny.a"),
        )
        .expect("copy");
        std::os::unix::fs::symlink(
            elsewhere.path().join("liblogtiny.a"),
            producer.path().join("lib/libescape.a"),
        )
        .expect("symlink");
        std::os::unix::fs::symlink("liblogtiny.a", producer.path().join("lib/libinside.a"))
            .expect("symlink");

        let error = export(producer.path(), "lib/libescape.a")
            .validate_role()
            .expect_err("the escaping symlink should be refused");
        assert_eq!(error.kind, LinkPlanErrorKind::MissingRole);
        assert!(error.message.contains("symlink"), "{}", error.message);

        assert!(export(producer.path(), "lib/libinside.a")
            .validate_role()
            .is_ok());
    }

    /// A role of the wrong kind of file is refused under its own code.
    #[test]
    fn a_dependency_role_path_must_be_a_file_of_its_kind() {
        let producer = producer();
        for (role, needle) in [
            ("lib", "is a directory"),
            ("lib/logtiny.o", "is an object file on disk"),
        ] {
            let error = export(producer.path(), role)
                .validate_role()
                .expect_err("the wrong kind should be refused");
            assert_eq!(error.kind, LinkPlanErrorKind::IncompatibleArtifactKind);
            assert!(error.message.contains(needle), "{role}: {}", error.message);
        }
        std::fs::write(producer.path().join("lib/libtext.a"), b"not native").expect("text");
        let error = export(producer.path(), "lib/libtext.a")
            .validate_role()
            .expect_err("a text file is not a static library");
        assert_eq!(error.kind, LinkPlanErrorKind::IncompatibleArtifactKind);
    }

    /// Every kind's code has an explanation `fol code explain` can print.
    #[test]
    fn every_link_plan_code_is_explained() {
        for kind in [
            LinkPlanErrorKind::SelfLink,
            LinkPlanErrorKind::LinkCycle,
            LinkPlanErrorKind::IncompatibleArtifactKind,
            LinkPlanErrorKind::TargetMismatch,
            LinkPlanErrorKind::ObjectFormatMismatch,
            LinkPlanErrorKind::MissingRole,
            LinkPlanErrorKind::DuplicateProvider,
            LinkPlanErrorKind::FrameworkNotSupported,
            LinkPlanErrorKind::ImportLibraryNotSupported,
            LinkPlanErrorKind::MissingProvider,
        ] {
            assert!(
                fol_diagnostics::explanation(kind.code()).is_some(),
                "{:?} ({}) has no explanation",
                kind,
                kind.code()
            );
        }
    }

    #[test]
    fn resolve_link_plan_disambiguates_duplicate_names_and_emits_object_extension() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        let obj_core = configured(&mut graph, BuildArtifactKind::Object, "core");
        let lib_core = configured(&mut graph, BuildArtifactKind::StaticLibrary, "core");
        graph.add_artifact_link(app, lib_core);

        let plan = resolve_link_plan(&graph, app, &[]).expect("link plan should resolve");
        assert_eq!(plan.atoms.len(), 1);
        assert_eq!(plan.atoms[0].kind, NativeArtifactKind::StaticLibrary);
        assert_eq!(plan.atoms[0].path.as_deref(), Some("libcore.a"));

        let mut obj_graph = BuildGraph::new();
        let obj_app = configured(&mut obj_graph, BuildArtifactKind::Executable, "app");
        let obj = configured(&mut obj_graph, BuildArtifactKind::Object, "part");
        obj_graph.add_artifact_link(obj_app, obj);
        let obj_plan = resolve_link_plan(&obj_graph, obj_app, &[]).expect("object link plan");
        assert_eq!(obj_plan.atoms[0].path.as_deref(), Some("part.o"));
        let _ = obj_core;
    }

    #[test]
    fn resolve_link_plan_rejects_escaping_exact_file_and_conflicting_providers() {
        let mut graph = BuildGraph::new();
        let app = configured(&mut graph, BuildArtifactKind::Executable, "app");
        graph
            .artifact_mut(app)
            .unwrap()
            .link_inputs
            .push(crate::native::NativeLinkDirective {
                input: crate::native::NativeLinkInput::Artifact(
                    crate::native::NativeArtifactDefinition {
                        name: "evil".to_string(),
                        relative_path: "../outside/libevil.a".to_string(),
                        kind: NativeArtifactKind::StaticLibrary,
                    },
                ),
                mode: NativeLinkMode::Static,
            });
        let err = resolve_link_plan(&graph, app, &[])
            .expect_err("escaping exact file path must be rejected");
        assert_eq!(err.kind, LinkPlanErrorKind::MissingRole);

        let mut dup_plan = NativeLinkPlan::new("app", target());
        dup_plan.push(NativeLinkAtom {
            origin: LinkAtomOrigin::ExactFile,
            name: "dup".to_string(),
            path: Some("a/libdup.a".to_string()),
            kind: NativeArtifactKind::StaticLibrary,
            mode: NativeLinkMode::Static,
            target: Some(target()),
            digest: None,
        });
        dup_plan.push(NativeLinkAtom {
            origin: LinkAtomOrigin::ExactFile,
            name: "dup".to_string(),
            path: Some("b/libdup.a".to_string()),
            kind: NativeArtifactKind::StaticLibrary,
            mode: NativeLinkMode::Static,
            target: Some(target()),
            digest: None,
        });
        assert!(dup_plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::DuplicateProvider));

        let mut mode_plan = NativeLinkPlan::new("app", target());
        mode_plan.push(NativeLinkAtom::system_library("z", NativeLinkMode::Static));
        mode_plan.push(NativeLinkAtom::system_library("z", NativeLinkMode::Dynamic));
        assert!(mode_plan
            .validate()
            .iter()
            .any(|error| error.kind == LinkPlanErrorKind::DuplicateProvider));
    }
}
