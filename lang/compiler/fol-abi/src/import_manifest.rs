//! The checked import manifest.
//!
//! Section 4.13 gives `fol tool bind c` the job of running the C pipeline once
//! and writing its accepted result down, so that ordinary compilation reads a
//! file instead of invoking a C preprocessor. This module is that file's
//! format, in both directions.
//!
//! It is written canonically -- sorted keys, no incidental order -- for the
//! same reason the export manifest is: the document is fingerprinted, and two
//! runs that accepted the same surface must produce the same bytes.
//!
//! The manifest is *checked*, never trusted, at two costs. `stale_input`
//! compares the recorded input digests against the files on disk, which is
//! cheap enough for every compile and catches the case that happens: the
//! header was edited and nobody re-bound. `verify_against` compares a whole
//! freshly produced manifest, which needs the C pipeline.

use crate::annotation::{ImportEffects, ImportErrorConvention};
use crate::import::{ImportedInterface, ImportedRoutine};
use crate::interface::{AbiCallingConvention, AbiDirection, AbiParameter, AbiSourceOrigin};
use crate::json::{escape, JsonError, JsonValue};
use crate::manifest::digest;
use crate::types::{
    AbiEscape, AbiMutability, AbiNullability, AbiOwnership, AbiScalar, AbiType, AbiTypeId,
    AbiTypeTable,
};

/// The schema name written into every import manifest.
pub const IMPORT_MANIFEST_SCHEMA: &str = "fol.abi.import";

/// The only schema version this compiler reads.
pub const IMPORT_MANIFEST_SCHEMA_VERSION: u32 = 1;

/// Where an import manifest came from, for cache identity.
///
/// Separate from the interface for the same reason section 4.11 separates the
/// two export fingerprints: a new compiler or a rebuilt provider changes how
/// the surface was produced without changing the surface.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ImportProvenance {
    /// The entry header, package-relative.
    pub header: String,
    /// Content digest of the entry header.
    ///
    /// A path alone cannot tell a reader whether the header still says what it
    /// said when the manifest was written, so a changed header would go on
    /// looking current.
    pub header_digest: String,
    /// The provider artifact, package-relative.
    pub provider: String,
    /// Content digest of the provider artifact.
    ///
    /// Without it a swapped archive is invisible: the manifest would still
    /// name the same path and still verify against itself, and an archive can
    /// carry the same symbol names with different code behind them.
    ///
    /// This assumes the provider is built reproducibly. GNU `ar` has defaulted
    /// to deterministic mode -- zeroed member timestamps, uid, and gid -- for
    /// years, so rebuilding the same source produces the same bytes. A toolchain
    /// that stamps its archives makes this report staleness after every rebuild;
    /// the diagnostic names the command that fixes it rather than failing
    /// obscurely.
    pub provider_digest: String,
    /// `object`, `static`, or `shared`.
    pub provider_kind: String,
    /// Exact paths to the provider's own dependencies, each with its digest.
    pub provider_dependencies: Vec<ProviderDependency>,
    /// Canonical SHA-256 digest of the inline C import contract in `build.fol`.
    pub contract_digest: Option<String>,
    /// The C compiler that measured the layouts.
    pub compiler: String,
    /// Content digest of that compiler.
    ///
    /// The same reasoning as `provider_digest`, applied to the tool rather
    /// than the artifact: this binary is what *measured* every offset, width,
    /// and signedness in the interface. Replace it at the same path -- a
    /// different major version, a different vendor -- and the path still
    /// matches while the measurements it would produce may not. Without this,
    /// a manifest measured by one compiler goes on looking current under
    /// another.
    pub compiler_digest: String,
    /// The target triple the layouts were measured for.
    pub target: String,
    /// The C standard the header was read as.
    pub dialect: String,
    /// Quoted-include roots, in declaration order.
    pub include_roots: Vec<String>,
    /// Angled-include roots, in declaration order.
    pub system_include_roots: Vec<String>,
    /// `NAME` or `NAME=VALUE`, in declaration order.
    pub defines: Vec<String>,
    /// The external sysroot the header was read against, when there is one.
    ///
    /// Recorded as a path and never digested. A sysroot is a directory tree of
    /// tens of thousands of files on this machine; hashing it on every build is
    /// not affordable, and it is not checked in, so a digest would differ
    /// between machines that are both correct. What actually reaches the
    /// interface from it are headers, and those are covered by `includes`
    /// (package-owned) or deliberately not (system-owned, machine-specific).
    pub sysroot: Option<String>,
    /// Package-owned headers the entry included, sorted by path.
    ///
    /// The entry header's digest alone does not describe what was read: a
    /// declaration can live in a file the entry includes, and editing *that*
    /// leaves every recorded digest unchanged. System includes are excluded on
    /// purpose -- they are machine-specific, and a checked-in manifest that
    /// digested `stdint.h` would go stale on a different machine that is not
    /// wrong.
    pub includes: Vec<ImportInclude>,
    /// Pinned sibling revisions, as `parc=<rev>` style entries in order.
    pub components: Vec<String>,
}

/// One library the provider needs, named exactly and digested.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProviderDependency {
    pub path: String,
    pub digest: String,
}

/// One package-owned header the entry pulled in, and what it said.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct ImportInclude {
    /// Package-relative path.
    pub path: String,
    pub digest: String,
}

/// A recorded input whose bytes no longer match the manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StaleImportInput {
    pub alias: String,
    /// What changed, for the message: `header` or `annotation overlay`.
    pub input: &'static str,
    /// The package-relative path the manifest recorded.
    pub path: String,
}

impl std::fmt::Display for StaleImportInput {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            formatter,
            "the {} '{}' has changed since C import '{}' was bound",
            self.input, self.path, self.alias
        )
    }
}

/// Where a package caches the generated ABI manifest for its C import `alias`.
pub fn import_manifest_path(package_root: &std::path::Path, alias: &str) -> std::path::PathBuf {
    package_root
        .join(".fol")
        .join("abi")
        .join(format!("{alias}.folabi.json"))
}

/// One accepted import, as written to `<alias>.folabi.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImportManifest {
    pub interface: ImportedInterface,
    pub provenance: ImportProvenance,
}

impl ImportManifest {
    /// The canonical document.
    pub fn canonical_json(&self) -> String {
        let interface = canonical_import_interface_json(&self.interface);
        let components = self
            .provenance
            .components
            .iter()
            .map(|component| quoted(component))
            .collect::<Vec<_>>()
            .join(",");
        // The interface object is embedded verbatim, so the bytes hashed by
        // `interface_fingerprint` appear unchanged inside the whole document.
        let list = |values: &[String]| {
            values
                .iter()
                .map(|value| quoted(value))
                .collect::<Vec<_>>()
                .join(",")
        };
        let optional = |value: &Option<String>| match value {
            Some(value) => quoted(value),
            None => "null".to_string(),
        };
        // Sorted at construction; rendered in that order so two scans that
        // visited the same files in a different sequence agree.
        let includes = self
            .provenance
            .includes
            .iter()
            .map(|include| {
                format!(
                    "{{\"digest\":{},\"path\":{}}}",
                    quoted(&include.digest),
                    quoted(&include.path)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        // Each dependency is a pair, kept in the order the build declared:
        // the resolver consumes them in that order, so it is part of the record.
        let dependencies = self
            .provenance
            .provider_dependencies
            .iter()
            .map(|dependency| {
                format!(
                    "{{\"digest\":{},\"path\":{}}}",
                    quoted(&dependency.digest),
                    quoted(&dependency.path)
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(
            "{{\"interface\":{interface},\"interface_fingerprint\":{},\
             \"provenance\":{{\"compiler\":{},\"compiler_digest\":{},\"components\":[{components}],\
             \"contract_digest\":{},\"defines\":[{}],\
             \"dialect\":{},\"header\":{},\"header_digest\":{},\
             \"include_roots\":[{}],\"includes\":[{includes}],\
             \"provider\":{},\"provider_dependencies\":[{dependencies}],\
             \"provider_digest\":{},\"provider_kind\":{},\
             \"system_include_roots\":[{}],\"sysroot\":{},\"target\":{}}},\
             \"provenance_fingerprint\":{}}}",
            quoted(&self.interface_fingerprint()),
            quoted(&self.provenance.compiler),
            quoted(&self.provenance.compiler_digest),
            optional(&self.provenance.contract_digest),
            list(&self.provenance.defines),
            quoted(&self.provenance.dialect),
            quoted(&self.provenance.header),
            quoted(&self.provenance.header_digest),
            list(&self.provenance.include_roots),
            quoted(&self.provenance.provider),
            quoted(&self.provenance.provider_digest),
            quoted(&self.provenance.provider_kind),
            list(&self.provenance.system_include_roots),
            optional(&self.provenance.sysroot),
            quoted(&self.provenance.target),
            quoted(&self.provenance_fingerprint()),
        )
    }

    /// The facts a FOL caller can see. Controls whether callers still compile.
    pub fn interface_fingerprint(&self) -> String {
        digest(canonical_import_interface_json(&self.interface).as_bytes())
    }

    /// How the surface was produced. Controls cache identity.
    pub fn provenance_fingerprint(&self) -> String {
        let mut rendered = String::new();
        for part in [
            self.provenance.header.as_str(),
            self.provenance.header_digest.as_str(),
            self.provenance.provider.as_str(),
            self.provenance.provider_digest.as_str(),
            self.provenance.provider_kind.as_str(),
            self.provenance.contract_digest.as_deref().unwrap_or(""),
            self.provenance.compiler.as_str(),
            self.provenance.compiler_digest.as_str(),
            self.provenance.target.as_str(),
            self.provenance.dialect.as_str(),
            self.provenance.sysroot.as_deref().unwrap_or(""),
        ] {
            rendered.push_str(part);
            rendered.push('\n');
        }
        for include in &self.provenance.includes {
            rendered.push_str(&include.path);
            rendered.push('=');
            rendered.push_str(&include.digest);
            rendered.push('\n');
        }
        for dep in &self.provenance.provider_dependencies {
            rendered.push_str(&dep.path);
            rendered.push('=');
            rendered.push_str(&dep.digest);
            rendered.push('\n');
        }
        // Order is significant for all three: an include root that comes first
        // shadows a later one, and a define can be redefined.
        for group in [
            &self.provenance.include_roots,
            &self.provenance.system_include_roots,
            &self.provenance.defines,
            &self.provenance.components,
        ] {
            for entry in group {
                rendered.push_str(entry);
                rendered.push('\n');
            }
            rendered.push('\u{1e}');
        }
        digest(rendered.as_bytes())
    }

    /// Read one back.
    pub fn parse(text: &str) -> Result<Self, ImportManifestError> {
        let document = JsonValue::parse(text)?;
        let interface = read_interface(document.field("interface")?)?;
        let provenance_value = document.field("provenance")?;
        let optional = |field: &'static str| -> Result<Option<String>, ImportManifestError> {
            match provenance_value.field(field)? {
                JsonValue::Null => Ok(None),
                other => Ok(Some(
                    other
                        .as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: field.to_string(),
                            expected: "string or null",
                        }))?
                        .to_string(),
                )),
            }
        };
        let list = |field: &'static str| -> Result<Vec<String>, ImportManifestError> {
            provenance_value
                .array_field(field)?
                .iter()
                .map(|item| {
                    item.as_str()
                        .map(str::to_string)
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: field.to_string(),
                            expected: "string",
                        }))
                })
                .collect::<Result<Vec<_>, _>>()
        };
        let provenance = ImportProvenance {
            header: provenance_value.string_field("header")?.to_string(),
            header_digest: provenance_value.string_field("header_digest")?.to_string(),
            provider: provenance_value.string_field("provider")?.to_string(),
            provider_digest: provenance_value
                .string_field("provider_digest")?
                .to_string(),
            provider_kind: provenance_value.string_field("provider_kind")?.to_string(),
            provider_dependencies: {
                let mut resolved = Vec::new();
                for value in provenance_value.array_field("provider_dependencies")? {
                    resolved.push(ProviderDependency {
                        digest: value.string_field("digest")?.to_string(),
                        path: value.string_field("path")?.to_string(),
                    });
                }
                resolved
            },
            contract_digest: optional("contract_digest")?,
            compiler: provenance_value.string_field("compiler")?.to_string(),
            compiler_digest: provenance_value
                .string_field("compiler_digest")?
                .to_string(),
            target: provenance_value.string_field("target")?.to_string(),
            dialect: provenance_value.string_field("dialect")?.to_string(),
            include_roots: list("include_roots")?,
            system_include_roots: list("system_include_roots")?,
            defines: list("defines")?,
            sysroot: optional("sysroot")?,
            includes: {
                let mut includes = Vec::new();
                for entry in provenance_value.array_field("includes")? {
                    includes.push(ImportInclude {
                        path: entry.string_field("path")?.to_string(),
                        digest: entry.string_field("digest")?.to_string(),
                    });
                }
                includes
            },
            components: list("components")?,
        };
        let manifest = Self {
            interface,
            provenance,
        };

        // A manifest whose recorded fingerprint disagrees with its own body
        // was edited by hand or truncated. Either way it is not evidence.
        let recorded = document.string_field("interface_fingerprint")?;
        let actual = manifest.interface_fingerprint();
        if recorded != actual {
            return Err(ImportManifestError::FingerprintMismatch {
                field: "interface",
                recorded: recorded.to_string(),
                actual,
            });
        }
        let recorded = document.string_field("provenance_fingerprint")?;
        let actual = manifest.provenance_fingerprint();
        if recorded != actual {
            return Err(ImportManifestError::FingerprintMismatch {
                field: "provenance",
                recorded: recorded.to_string(),
                actual,
            });
        }
        Ok(manifest)
    }

    /// Reports the first recorded input whose bytes or contract no longer match.
    #[allow(clippy::too_many_arguments)]
    pub fn stale_input(
        &self,
        header_digest: &str,
        contract_digest: Option<&str>,
        provider_digest: &str,
        includes: &std::collections::BTreeMap<String, String>,
        provider_dependencies: &[ProviderDependency],
        compiler_digest: Option<&str>,
        target: Option<&str>,
    ) -> Option<StaleImportInput> {
        if self.provenance.header_digest != header_digest {
            return Some(StaleImportInput {
                alias: self.interface.alias.clone(),
                input: "header",
                path: self.provenance.header.clone(),
            });
        }
        if self.provenance.provider_digest != provider_digest {
            return Some(StaleImportInput {
                alias: self.interface.alias.clone(),
                input: "provider",
                path: self.provenance.provider.clone(),
            });
        }
        for include in &self.provenance.includes {
            if includes.get(include.path.as_str()) != Some(&include.digest) {
                return Some(StaleImportInput {
                    alias: self.interface.alias.clone(),
                    input: "included header",
                    path: include.path.clone(),
                });
            }
        }
        if self.provenance.provider_dependencies != provider_dependencies {
            return Some(StaleImportInput {
                alias: self.interface.alias.clone(),
                input: "provider dependency",
                path: provider_dependencies
                    .first()
                    .map(|dep| dep.path.clone())
                    .unwrap_or_else(|| self.provenance.provider.clone()),
            });
        }
        if self.provenance.contract_digest.as_deref() != contract_digest {
            return Some(StaleImportInput {
                alias: self.interface.alias.clone(),
                input: "build.fol contract",
                path: "build.fol".to_string(),
            });
        }
        if let Some(expected_compiler) = compiler_digest {
            if self.provenance.compiler_digest != expected_compiler {
                return Some(StaleImportInput {
                    alias: self.interface.alias.clone(),
                    input: "compiler",
                    path: self.provenance.compiler.clone(),
                });
            }
        }
        if let Some(expected_target) = target {
            if self.provenance.target != expected_target {
                return Some(StaleImportInput {
                    alias: self.interface.alias.clone(),
                    input: "target",
                    path: expected_target.to_string(),
                });
            }
        }
        None
    }

    /// Check a checked-in manifest against a freshly produced one.
    ///
    /// This is what makes the file evidence rather than a cache: the build
    /// re-runs the pipeline and refuses to link a surface that no longer
    /// matches what the source was compiled against.
    pub fn verify_against(&self, fresh: &Self) -> Result<(), ImportManifestError> {
        if self.interface.alias != fresh.interface.alias {
            return Err(ImportManifestError::AliasMismatch {
                recorded: self.interface.alias.clone(),
                actual: fresh.interface.alias.clone(),
            });
        }
        let recorded = self.interface_fingerprint();
        let actual = fresh.interface_fingerprint();
        if recorded != actual {
            return Err(ImportManifestError::StaleInterface {
                alias: self.interface.alias.clone(),
                recorded,
                actual,
            });
        }
        Ok(())
    }
}

/// The interface half, which is what `interface_fingerprint` hashes.
pub fn canonical_import_interface_json(interface: &ImportedInterface) -> String {
    let types = interface
        .types
        .iter()
        .map(|(id, ty)| render_type(id, ty))
        .collect::<Vec<_>>()
        .join(",");
    // Sorted by symbol: header declaration order is not an ABI fact, and
    // reordering two declarations must not change the fingerprint.
    let mut routines: Vec<&ImportedRoutine> = interface.routines.iter().collect();
    routines.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    let routines = routines
        .into_iter()
        .map(render_routine)
        .collect::<Vec<_>>()
        .join(",");
    // Written only when present, so an import naming no typedef keeps the
    // document, and the fingerprint, it always had.
    let type_aliases = if interface.type_aliases.is_empty() {
        String::new()
    } else {
        let entries = interface
            .type_aliases
            .iter()
            .map(|(name, id)| format!("{{\"name\":{},\"type\":{}}}", quoted(name), id.0))
            .collect::<Vec<_>>()
            .join(",");
        format!("\"type_aliases\":[{entries}],")
    };
    // Written only when present. Each value is a decimal string, spanning
    // `INT64_MIN ..= UINT64_MAX`.
    let constants = if interface.constants.is_empty() {
        String::new()
    } else {
        let entries = interface
            .constants
            .iter()
            .map(|(name, constant)| {
                format!(
                    "{{\"name\":{},\"type\":{},\"value\":{}}}",
                    quoted(name),
                    constant.type_id.0,
                    quoted(&constant.value.to_string())
                )
            })
            .collect::<Vec<_>>()
            .join(",");
        format!("\"constants\":[{entries}],")
    };

    format!(
        "{{\"alias\":{},{constants}\"routines\":[{routines}],\"schema\":{},\
         \"schema_version\":{IMPORT_MANIFEST_SCHEMA_VERSION},\"target\":{},{type_aliases}\
         \"types\":[{types}]}}",
        quoted(&interface.alias),
        quoted(IMPORT_MANIFEST_SCHEMA),
        quoted(interface.target.rust_target_triple()),
    )
}

fn render_routine(routine: &ImportedRoutine) -> String {
    let parameters = routine
        .parameters
        .iter()
        .map(|parameter| {
            format!(
                "{{\"direction\":{},\"name\":{},\"type\":{}}}",
                quoted(parameter.direction.as_str()),
                quoted(&parameter.name),
                parameter.type_id.0
            )
        })
        .collect::<Vec<_>>()
        .join(",");
    // The handle fact is part of the interface, not the provenance: changing a
    // routine from borrowing a handle to consuming it changes who owes the
    // release, which every caller has to be recompiled against.
    let handle = match &routine.handle {
        Some(use_) => format!(
            "{{\"domain\":{},\"role\":{}}}",
            quoted(&use_.domain),
            quoted(use_.role.as_str())
        ),
        None => "null".to_string(),
    };
    let callback = match &routine.callback {
        Some(use_) => format!(
            "{{\"context\":{},\"context_setter\":{},{}\"kept_by\":{},\"parameters\":[{}],\"string_lists\":[{}],\"strings\":[{}]}}",
            match &use_.context {
                Some(crate::annotation::CallbackContext::Parameter(context)) => {
                    format!("{{\"kind\":\"parameter\",\"name\":{}}}", quoted(context))
                }
                Some(crate::annotation::CallbackContext::Keeper) => {
                    "{\"kind\":\"keeper\"}".to_string()
                }
                None => "null".to_string(),
            },
            match &use_.context_setter {
                Some(setter) => quoted(setter),
                None => "null".to_string(),
            },
            // Written only when declared: a slot found by type adds nothing a
            // reader of the manifest could act on.
            match use_.context_slot {
                Some(crate::CallbackContextSlot::First) => "\"context_slot\":\"first\",".to_string(),
                Some(crate::CallbackContextSlot::Last) => "\"context_slot\":\"last\",".to_string(),
                Some(crate::CallbackContextSlot::Absent) | None => String::new(),
            },
            match &use_.kept_by {
                Some(keeper) => quoted(keeper),
                None => "null".to_string(),
            },
            use_.parameters
                .iter()
                .map(|name| quoted(name))
                .collect::<Vec<_>>()
                .join(","),
            use_.string_lists
                .iter()
                .map(|position| position.to_string())
                .collect::<Vec<_>>()
                .join(","),
            use_.strings
                .iter()
                .map(|position| position.to_string())
                .collect::<Vec<_>>()
                .join(",")
        ),
        None => "null".to_string(),
    };
    // Part of the interface for the same reason the handle is: unpairing a
    // buffer changes the routine's arity as FOL sees it.
    // `null`, one pairing, or a list of several: a routine with none or one
    // keeps the document it always had.
    let pairing = |use_: &crate::annotation::BufferUse| {
        format!(
            "{{\"length\":{},\"parameter\":{}}}",
            quoted(&use_.length),
            quoted(&use_.parameter)
        )
    };
    let buffer = match routine.buffers.as_slice() {
        [] => "null".to_string(),
        [one] => pairing(one),
        several => format!(
            "[{}]",
            several.iter().map(pairing).collect::<Vec<_>>().join(",")
        ),
    };
    // The release pairing is interface, not provenance: unpairing it changes
    // who frees the memory.
    let owned = match (&routine.owned_buffer, &routine.owned_destroy) {
        (Some(use_), Some(destroy)) => format!(
            "{{\"capacity\":{},\"destroy\":{},\"domain\":{},\"length\":{},\"role\":{}}}",
            match &use_.capacity {
                Some(name) => quoted(name),
                None => "null".to_string(),
            },
            quoted(destroy),
            quoted(&use_.domain),
            quoted(&use_.length),
            quoted(use_.role.as_str())
        ),
        _ => "null".to_string(),
    };
    let handle_borrows = routine
        .handle_borrows
        .iter()
        .map(|name| quoted(name))
        .collect::<Vec<_>>()
        .join(",");
    let pass_null = routine
        .pass_null
        .iter()
        .map(|name| quoted(name))
        .collect::<Vec<_>>()
        .join(",");
    let strings = routine
        .strings
        .iter()
        .map(|name| quoted(name))
        .collect::<Vec<_>>()
        .join(",");
    // Written only when declared, so every other routine keeps its bytes.
    let releases = routine
        .releases_kept
        .as_ref()
        .map(|parameter| format!("\"releases_kept\":{},", quoted(parameter)))
        .unwrap_or_default();
    // Written only when declared, and every field in declaration order: the
    // adapter's mirror of the record is built from it.
    let table = routine
        .callback_table
        .as_ref()
        .map(|table| {
            let fields = table
                .fields
                .iter()
                .map(|field| {
                    format!(
                        "{{\"callback\":{},\"field\":{},\"type\":{}}}",
                        field
                            .callback
                            .as_ref()
                            .map(|name| quoted(name))
                            .unwrap_or_else(|| "null".to_string()),
                        quoted(&field.field),
                        field.type_id.0
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "\"callback_table\":{{\"fields\":[{fields}],\"parameter\":{},\"record\":{}}},",
                quoted(&table.parameter),
                quoted(&table.record)
            )
        })
        .unwrap_or_default();
    let upcasts = if routine.upcasts.is_empty() {
        String::new()
    } else {
        format!(
            ",\"upcasts\":[{}]",
            routine
                .upcasts
                .iter()
                .map(|name| quoted(name))
                .collect::<Vec<_>>()
                .join(",")
        )
    };
    let written = routine
        .written
        .as_ref()
        .map(|written| {
            // The default is left out, so a manifest without it is unchanged.
            let length_in = match written.length_in {
                crate::annotation::WrittenLengthIn::Zero => String::new(),
                other => format!(",\"length_in\":{}", quoted(other.as_str())),
            };
            format!(
                ",\"written\":{{\"capacity\":{},\"length\":{}{length_in},\"parameter\":{}}}",
                written.capacity,
                quoted(&written.length),
                quoted(&written.parameter)
            )
        })
        .unwrap_or_default();
    let field_read = routine
        .field_read
        .as_ref()
        .map(|read| {
            let kind = match read.kind {
                crate::import::FieldReadKind::ScalarOrHandle => String::new(),
                crate::import::FieldReadKind::CopiedString => {
                    ",\"kind\":\"copied-string\"".to_string()
                }
                crate::import::FieldReadKind::ByteSlice => ",\"kind\":\"byte-slice\"".to_string(),
                crate::import::FieldReadKind::ArrayElement {
                    double_indirection: false,
                } => ",\"kind\":\"array-element\"".to_string(),
                crate::import::FieldReadKind::ArrayElement {
                    double_indirection: true,
                } => ",\"kind\":\"array-pointer-element\"".to_string(),
            };
            format!(
                "\"field_read\":{{\"by_address\":{},\"field\":{}{kind}}},",
                read.by_address,
                quoted(&read.field)
            )
        })
        .unwrap_or_default();
    let string_lists = if routine.string_lists.is_empty() {
        String::new()
    } else {
        let items = routine
            .string_lists
            .iter()
            .map(|u| {
                let len = match &u.length {
                    Some(l) => format!(",\"length\":{}", quoted(l)),
                    None => String::new(),
                };
                format!("{{\"parameter\":{}{len}}}", quoted(&u.parameter))
            })
            .collect::<Vec<_>>()
            .join(",");
        format!(",\"string_lists\":[{items}]")
    };
    let loader = routine
        .loader
        .as_ref()
        .map(|name| format!(",\"loader\":{}", quoted(name)))
        .unwrap_or_default();
    let borrowed_array_length = routine
        .borrowed_array_length
        .as_ref()
        .map(|name| format!(",\"borrowed_array_length\":{}", quoted(name)))
        .unwrap_or_default();
    let nullable_result = if routine.nullable_result {
        ",\"nullable_result\":true"
    } else {
        ""
    };
    let out_string = if routine.out_string {
        ",\"out_string\":true"
    } else {
        ""
    };
    format!(
        "{{\"buffer\":{buffer}{borrowed_array_length},\"callback\":{callback},{table}\"context_setter_for\":{},\"convention\":{},\
         \"effects\":{{\"allocates\":{},\"hosted\":{}}},\
         \"error\":{},{field_read}\"fol_name\":{},\"function_pointer_result\":{},\"handle\":{handle},\
         \"handle_borrows\":[{handle_borrows}]{loader}{nullable_result}{out_string},\"owned_buffer\":{owned},\
         \"origin\":{{\"column\":{},\"file\":{},\"line\":{}}},\
         \"parameters\":[{parameters}],\"pass_null\":[{pass_null}],{releases}\"result\":{},\"strings\":[{strings}]{string_lists},\"symbol\":{}{upcasts}{written}}}",
        match &routine.context_setter_for {
            Some(domain) => quoted(domain),
            None => "null".to_string(),
        },
        quoted(routine.convention.as_str()),
        routine.effects.allocates,
        routine.effects.hosted,
        render_error(&routine.error),
        quoted(&routine.fol_name),
        routine.result_is_function_pointer,
        routine.origin.column,
        quoted(&routine.origin.file),
        routine.origin.line,
        routine.result.0,
        quoted(&routine.symbol),
    )
}

fn render_error(error: &ImportErrorConvention) -> String {
    match error {
        ImportErrorConvention::Infallible => "{\"kind\":\"infallible\"}".to_string(),
        ImportErrorConvention::Status {
            success,
            failure,
            out_parameter,
        } => format!(
            "{{\"failure\":[{}],\"kind\":\"status\",\"out\":{},\"success\":[{}]}}",
            render_integers(failure),
            quoted(out_parameter),
            render_integers(success),
        ),
    }
}

fn render_integers(values: &[i64]) -> String {
    values
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join(",")
}

fn render_type(id: AbiTypeId, ty: &AbiType) -> String {
    let body = match ty {
        AbiType::Void => "\"kind\":\"void\"".to_string(),
        AbiType::Scalar(scalar) => format!(
            "\"kind\":\"scalar\",\"scalar\":{}",
            quoted(&scalar_name(*scalar))
        ),
        AbiType::Pointer {
            target,
            mutability,
            nullability,
            ownership,
            escape: escape_rule,
            destructor,
        } => format!(
            "\"destructor\":{},\"escape\":{},\"kind\":\"pointer\",\"mutability\":{},\
             \"nullability\":{},\"ownership\":{},\"target\":{}",
            match destructor {
                Some(name) => quoted(name),
                None => "null".to_string(),
            },
            quoted(match escape_rule {
                AbiEscape::CallScoped => "call-scoped",
                AbiEscape::Retained => "retained",
            }),
            quoted(match mutability {
                AbiMutability::Const => "const",
                AbiMutability::Mutable => "mutable",
            }),
            quoted(match nullability {
                AbiNullability::NonNull => "non-null",
                AbiNullability::Nullable => "nullable",
            }),
            quoted(match ownership {
                AbiOwnership::Borrowed => "borrowed",
                AbiOwnership::Transferred => "transferred",
            }),
            target.0,
        ),
        // An opaque handle is a name and nothing else. That is the whole point:
        // the domain is the identity, and a consumer may only pass it back.
        AbiType::OpaqueHandle { name } => {
            format!("\"kind\":\"opaque-handle\",\"name\":{}", quoted(name))
        }
        AbiType::Callback {
            parameters,
            result,
            context,
            keeper_record,
        } => {
            let rendered = parameters
                .iter()
                .map(|id| id.0.to_string())
                .collect::<Vec<_>>()
                .join(",");
            // `context_last` and `keeper_record` only when they are: a plain
            // first-position context keeps the document every existing
            // callback manifest already has.
            let last = if *context == crate::types::CallbackContextSlot::Last {
                ",\"context_last\":true"
            } else {
                ""
            };
            let keeper = keeper_record
                .as_ref()
                .map(|record| format!(",\"keeper_record\":{}", quoted(record)))
                .unwrap_or_default();
            format!(
                "\"context\":{}{last}{keeper},\"kind\":\"callback\",\"parameters\":[{rendered}],\
                 \"result\":{}",
                context.is_present(),
                result.0
            )
        }
        AbiType::Record {
            name,
            fields,
            align,
        } => {
            // Field order is semantic -- it decides every offset -- so it is
            // written as declared and never sorted. Same spelling as the
            // export manifest, so one reader could serve both. A raised
            // alignment is written only when present.
            let rendered = fields
                .iter()
                .map(|field| {
                    format!(
                        "{{\"name\":{},\"type\":{}}}",
                        quoted(&field.name),
                        field.type_id.0
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            let align = align
                .map(|bytes| format!(",\"align\":{bytes}"))
                .unwrap_or_default();
            format!(
                "\"kind\":\"record\",\"fields\":[{rendered}],\"name\":{}{align}",
                quoted(name)
            )
        }
        // A slice's element and mutability are the whole type: an address
        // with no element size counts nothing, and whether the provider may
        // write through it decides which loan FOL has to hold.
        AbiType::CString { mutability } => format!(
            "\"kind\":\"c-string\",\"mutability\":{}",
            quoted(match mutability {
                AbiMutability::Const => "const",
                AbiMutability::Mutable => "mutable",
            })
        ),
        AbiType::CStringList { counted } => {
            format!("\"counted\":{counted},\"kind\":\"c-string-list\"")
        }
        AbiType::RawBytes { mutability } => format!(
            "\"kind\":\"raw-bytes\",\"mutability\":{}",
            quoted(match mutability {
                AbiMutability::Const => "const",
                AbiMutability::Mutable => "mutable",
            })
        ),
        AbiType::RawSlice {
            element,
            mutability,
        } => format!(
            "\"element\":{},\"kind\":\"raw-slice\",\"mutability\":{}",
            element.0,
            quoted(match mutability {
                AbiMutability::Const => "const",
                AbiMutability::Mutable => "mutable",
            })
        ),
        AbiType::OffsetPointer => "\"kind\":\"offset-pointer\"".to_string(),
        AbiType::CopiedSlice { element } => {
            format!("\"element\":{},\"kind\":\"copied-slice\"", element.0)
        }
        AbiType::CopiedString => "\"kind\":\"copied-string\"".to_string(),
        AbiType::CopiedStringList => "\"kind\":\"copied-string-list\"".to_string(),
        AbiType::Array { element, len } => {
            format!("\"element\":{},\"kind\":\"array\",\"len\":{len}", element.0)
        }
        AbiType::BorrowedSlice {
            element,
            mutability,
        } => format!(
            "\"element\":{},\"kind\":\"borrowed-slice\",\"mutability\":{}",
            element.0,
            quoted(match mutability {
                AbiMutability::Const => "const",
                AbiMutability::Mutable => "mutable",
            })
        ),
        // Anything still unwritten would put a type in the manifest that
        // nothing can parse, so it must not have been projected in the first
        // place.
        other => format!("\"kind\":{}", quoted(other.kind_name())),
    };
    format!("{{\"id\":{},{body}}}", id.0)
}

fn scalar_name(scalar: AbiScalar) -> String {
    match scalar {
        AbiScalar::Bool => "bool".to_string(),
        AbiScalar::Char => "char".to_string(),
        AbiScalar::Int(width) => format!(
            "{}{}",
            if width.is_signed() { "i" } else { "u" },
            width.bits().expect("arch widths never reach the ABI")
        ),
        AbiScalar::Float(width) => format!(
            "f{}",
            match width {
                fol_types::FloatWidth::F32 => 32,
                _ => 64,
            }
        ),
    }
}

fn scalar_for_name(name: &str) -> Option<AbiScalar> {
    Some(match name {
        "bool" => AbiScalar::Bool,
        "char" => AbiScalar::Char,
        "i8" => AbiScalar::Int(fol_types::IntWidth::I8),
        "i16" => AbiScalar::Int(fol_types::IntWidth::I16),
        "i32" => AbiScalar::Int(fol_types::IntWidth::I32),
        "i64" => AbiScalar::Int(fol_types::IntWidth::I64),
        "u8" => AbiScalar::Int(fol_types::IntWidth::U8),
        "u16" => AbiScalar::Int(fol_types::IntWidth::U16),
        "u32" => AbiScalar::Int(fol_types::IntWidth::U32),
        "u64" => AbiScalar::Int(fol_types::IntWidth::U64),
        "f32" => AbiScalar::Float(fol_types::FloatWidth::F32),
        "f64" => AbiScalar::Float(fol_types::FloatWidth::F64),
        _ => return None,
    })
}

fn read_interface(value: &JsonValue) -> Result<ImportedInterface, ImportManifestError> {
    let schema = value.string_field("schema")?;
    if schema != IMPORT_MANIFEST_SCHEMA {
        return Err(ImportManifestError::UnknownSchema {
            found: schema.to_string(),
        });
    }
    let version = value.integer_field("schema_version")?;
    if version != i64::from(IMPORT_MANIFEST_SCHEMA_VERSION) {
        return Err(ImportManifestError::UnsupportedVersion { found: version });
    }
    let triple = value.string_field("target")?;
    let target = fol_types::ResolvedTarget::resolve(triple).map_err(|_| {
        ImportManifestError::UnknownTarget {
            triple: triple.to_string(),
        }
    })?;

    // The table is written in id order and read back positionally, so an id
    // that does not match its position means the document was reordered.
    let mut types = AbiTypeTable::new();
    for (position, entry) in value.array_field("types")?.iter().enumerate() {
        let id = entry.integer_field("id")?;
        let ty = read_type(entry)?;
        let interned = types.intern(ty);
        if id != interned.0 as i64 || position != interned.0 {
            return Err(ImportManifestError::TypeTableOutOfOrder {
                expected: position,
                found: id,
            });
        }
    }

    for (id, ty) in types.iter() {
        for referenced in ty.referenced_type_ids() {
            if types.get(referenced).is_none() {
                return Err(ImportManifestError::DanglingTypeId {
                    symbol: format!("type#{}", id.0),
                    id: referenced.0 as i64,
                });
            }
        }
    }

    let mut routines = Vec::new();
    for entry in value.array_field("routines")? {
        routines.push(read_routine(entry, &types)?);
    }

    let mut type_aliases = std::collections::BTreeMap::new();
    if value
        .as_object()
        .is_some_and(|object| object.contains_key("type_aliases"))
    {
        for entry in value.array_field("type_aliases")? {
            let name = entry.string_field("name")?;
            let id = read_type_id(entry.integer_field("type")?, &types, name)?;
            type_aliases.insert(name.to_string(), id);
        }
    }

    let mut constants = std::collections::BTreeMap::new();
    if value
        .as_object()
        .is_some_and(|object| object.contains_key("constants"))
    {
        for entry in value.array_field("constants")? {
            let name = entry.string_field("name")?;
            let type_id = read_type_id(entry.integer_field("type")?, &types, name)?;
            let value = read_constant_value(entry, &types, type_id, name)?;
            constants.insert(
                name.to_string(),
                crate::import::ImportedConstant { type_id, value },
            );
        }
    }

    Ok(ImportedInterface {
        alias: value.string_field("alias")?.to_string(),
        target,
        types,
        routines,
        type_aliases,
        constants,
    })
}

/// One enumerator's value, checked to be an integer its storage scalar holds.
fn read_constant_value(
    entry: &JsonValue,
    types: &AbiTypeTable,
    type_id: AbiTypeId,
    name: &str,
) -> Result<i128, ImportManifestError> {
    let invalid = |reason: &'static str| ImportManifestError::InvalidConstant {
        name: name.to_string(),
        reason,
    };
    let Some(AbiType::Scalar(AbiScalar::Int(width))) = types.get(type_id) else {
        return Err(invalid("is not typed at an integer scalar"));
    };
    let value: i128 = entry
        .string_field("value")?
        .parse()
        .map_err(|_| invalid("has a value that is not a decimal integer"))?;
    let (lowest, highest) = width.constant_bounds();
    let fits = if value < 0 {
        value.unsigned_abs() <= lowest
    } else {
        value.unsigned_abs() <= highest
    };
    if !fits {
        return Err(invalid("has a value its storage scalar cannot hold"));
    }
    Ok(value)
}

fn read_mutability(entry: &JsonValue) -> Result<AbiMutability, ImportManifestError> {
    AbiMutability::from_keyword(entry.string_field("mutability")?).ok_or_else(|| {
        ImportManifestError::Json(JsonError::WrongType {
            field: "mutability".to_string(),
            expected: "\"const\" or \"mutable\"",
        })
    })
}

fn read_nullability(entry: &JsonValue) -> Result<AbiNullability, ImportManifestError> {
    AbiNullability::from_keyword(entry.string_field("nullability")?).ok_or_else(|| {
        ImportManifestError::Json(JsonError::WrongType {
            field: "nullability".to_string(),
            expected: "\"non-null\" or \"nullable\"",
        })
    })
}

fn read_ownership(entry: &JsonValue) -> Result<AbiOwnership, ImportManifestError> {
    AbiOwnership::from_keyword(entry.string_field("ownership")?).ok_or_else(|| {
        ImportManifestError::Json(JsonError::WrongType {
            field: "ownership".to_string(),
            expected: "\"borrowed\" or \"transferred\"",
        })
    })
}

fn read_escape(entry: &JsonValue) -> Result<AbiEscape, ImportManifestError> {
    AbiEscape::from_keyword(entry.string_field("escape")?).ok_or_else(|| {
        ImportManifestError::Json(JsonError::WrongType {
            field: "escape".to_string(),
            expected: "\"call-scoped\" or \"retained\"",
        })
    })
}

fn read_optional_bool(entry: &JsonValue, field: &str) -> Result<bool, ImportManifestError> {
    match entry.as_object().and_then(|object| object.get(field)) {
        None => Ok(false),
        Some(_) => Ok(entry.bool_field(field)?),
    }
}

fn read_type(entry: &JsonValue) -> Result<AbiType, ImportManifestError> {
    let kind = entry.string_field("kind")?;
    Ok(match kind {
        "void" => AbiType::Void,
        "scalar" => {
            let name = entry.string_field("scalar")?;
            AbiType::Scalar(scalar_for_name(name).ok_or_else(|| {
                ImportManifestError::UnknownScalar {
                    name: name.to_string(),
                }
            })?)
        }
        "record" => {
            let mut fields = Vec::new();
            for field in entry.array_field("fields")? {
                fields.push(crate::types::AbiField {
                    name: field.string_field("name")?.to_string(),
                    type_id: AbiTypeId(usize::try_from(field.integer_field("type")?).map_err(
                        |_| {
                            ImportManifestError::Json(JsonError::WrongType {
                                field: "type".to_string(),
                                expected: "a type index",
                            })
                        },
                    )?),
                });
            }
            let align = match entry.as_object().and_then(|object| object.get("align")) {
                None | Some(JsonValue::Null) => None,
                Some(_) => {
                    let raw = entry.integer_field("align")?;
                    let parsed = u64::try_from(raw)
                        .ok()
                        .filter(|value| value.is_power_of_two())
                        .ok_or_else(|| {
                            ImportManifestError::Json(JsonError::WrongType {
                                field: "align".to_string(),
                                expected: "a power-of-two byte alignment",
                            })
                        })?;
                    Some(parsed)
                }
            };
            AbiType::Record {
                name: entry.string_field("name")?.to_string(),
                fields,
                align,
            }
        }
        "pointer" => AbiType::Pointer {
            target: AbiTypeId(
                usize::try_from(entry.integer_field("target")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "target".to_string(),
                        expected: "a type index",
                    })
                })?,
            ),
            mutability: read_mutability(entry)?,
            nullability: read_nullability(entry)?,
            ownership: read_ownership(entry)?,
            escape: read_escape(entry)?,
            destructor: match entry.field("destructor")? {
                JsonValue::Null => None,
                JsonValue::String(text) => Some(text.clone()),
                _ => {
                    return Err(ImportManifestError::Json(JsonError::WrongType {
                        field: "destructor".to_string(),
                        expected: "a string or null",
                    }))
                }
            },
        },
        "c-string" => AbiType::CString {
            mutability: read_mutability(entry)?,
        },
        "c-string-list" => AbiType::CStringList {
            counted: entry.bool_field("counted")?,
        },
        "raw-bytes" => AbiType::RawBytes {
            mutability: read_mutability(entry)?,
        },
        "raw-slice" => AbiType::RawSlice {
            element: AbiTypeId(
                usize::try_from(entry.integer_field("element")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "element".to_string(),
                        expected: "a type index",
                    })
                })?,
            ),
            mutability: read_mutability(entry)?,
        },
        "offset-pointer" => AbiType::OffsetPointer,
        "copied-slice" => AbiType::CopiedSlice {
            element: AbiTypeId(
                usize::try_from(entry.integer_field("element")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "element".to_string(),
                        expected: "a type index",
                    })
                })?,
            ),
        },
        "copied-string" => AbiType::CopiedString,
        "copied-string-list" => AbiType::CopiedStringList,
        "array" => AbiType::Array {
            element: AbiTypeId(
                usize::try_from(entry.integer_field("element")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "element".to_string(),
                        expected: "a type index",
                    })
                })?,
            ),
            len: u64::try_from(entry.integer_field("len")?).map_err(|_| {
                ImportManifestError::Json(JsonError::WrongType {
                    field: "len".to_string(),
                    expected: "an element count",
                })
            })?,
        },
        "borrowed-slice" => AbiType::BorrowedSlice {
            element: AbiTypeId(
                usize::try_from(entry.integer_field("element")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "element".to_string(),
                        expected: "a type index",
                    })
                })?,
            ),
            mutability: read_mutability(entry)?,
        },
        "opaque-handle" => AbiType::OpaqueHandle {
            name: entry.string_field("name")?.to_string(),
        },
        "callback" => {
            let mut parameters = Vec::new();
            for parameter in entry.array_field("parameters")? {
                let index =
                    parameter
                        .as_i64()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "parameters".to_string(),
                            expected: "a type index",
                        }))?;
                parameters.push(callback_type_index(index)?);
            }
            let has_context = entry.bool_field("context")?;
            let context_last = read_optional_bool(entry, "context_last")?;
            if !has_context && context_last {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "context_last".to_string(),
                    expected: "false when context is absent",
                }));
            }
            let context = if has_context {
                if context_last {
                    crate::types::CallbackContextSlot::Last
                } else {
                    crate::types::CallbackContextSlot::First
                }
            } else {
                crate::types::CallbackContextSlot::Absent
            };
            let keeper_record = match entry
                .as_object()
                .and_then(|object| object.get("keeper_record"))
            {
                None | Some(JsonValue::Null) => None,
                Some(JsonValue::String(text)) => Some(text.clone()),
                Some(_) => {
                    return Err(ImportManifestError::Json(JsonError::WrongType {
                        field: "keeper_record".to_string(),
                        expected: "a string or null",
                    }))
                }
            };
            AbiType::Callback {
                parameters,
                result: callback_type_index(entry.integer_field("result")?)?,
                context,
                keeper_record,
            }
        }
        other => {
            return Err(ImportManifestError::UnsupportedTypeKind {
                kind: other.to_string(),
            })
        }
    })
}

fn read_routine(
    entry: &JsonValue,
    types: &AbiTypeTable,
) -> Result<ImportedRoutine, ImportManifestError> {
    let symbol = entry.string_field("symbol")?.to_string();
    let mut parameters = Vec::new();
    for parameter in entry.array_field("parameters")? {
        parameters.push(AbiParameter {
            name: parameter.string_field("name")?.to_string(),
            type_id: read_type_id(parameter.integer_field("type")?, types, &symbol)?,
            direction: match parameter.string_field("direction")? {
                "in" => AbiDirection::In,
                "out" => AbiDirection::Out,
                "inout" => AbiDirection::InOut,
                _ => {
                    return Err(ImportManifestError::Json(JsonError::WrongType {
                        field: "direction".to_string(),
                        expected: "\"in\", \"out\", or \"inout\"",
                    }))
                }
            },
        });
    }
    let owned = read_owned_buffer(entry.field("owned_buffer")?)?;
    let effects_value = entry.field("effects")?;
    let origin_value = entry.field("origin")?;

    Ok(ImportedRoutine {
        fol_name: entry.string_field("fol_name")?.to_string(),
        convention: match entry.string_field("convention")? {
            "C" => AbiCallingConvention::C,
            other => {
                return Err(ImportManifestError::UnknownConvention {
                    convention: other.to_string(),
                })
            }
        },
        result: read_type_id(entry.integer_field("result")?, types, &symbol)?,
        error: read_error(entry.field("error")?)?,
        effects: ImportEffects {
            allocates: effects_value.bool_field("allocates")?,
            hosted: effects_value.bool_field("hosted")?,
        },
        handle: read_handle(entry.field("handle")?)?,
        callback: read_callback(entry.field("callback")?)?,
        buffers: read_buffers(entry.field("buffer")?)?,
        handle_borrows: {
            let mut names = std::collections::BTreeSet::new();
            for value in entry.array_field("handle_borrows")? {
                names.insert(
                    value
                        .as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "handle_borrows".to_string(),
                            expected: "a string",
                        }))?
                        .to_string(),
                );
            }
            names
        },
        pass_null: {
            let mut names = std::collections::BTreeSet::new();
            for value in entry.array_field("pass_null")? {
                names.insert(
                    value
                        .as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "pass_null".to_string(),
                            expected: "a string",
                        }))?
                        .to_string(),
                );
            }
            names
        },
        strings: {
            let mut names = std::collections::BTreeSet::new();
            for value in entry.array_field("strings")? {
                names.insert(
                    value
                        .as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "strings".to_string(),
                            expected: "a string",
                        }))?
                        .to_string(),
                );
            }
            names
        },
        string_lists: match entry.field("string_lists") {
            Ok(JsonValue::Array(items)) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    let parameter = item.string_field("parameter")?.to_string();
                    let length = match item.field("length") {
                        Ok(JsonValue::String(s)) => Some(s.clone()),
                        Ok(JsonValue::Null) | Err(_) => None,
                        Ok(_) => {
                            return Err(ImportManifestError::Json(JsonError::WrongType {
                                field: "length".to_string(),
                                expected: "a string or null",
                            }));
                        }
                    };
                    out.push(crate::annotation::StringListUse { parameter, length });
                }
                out
            }
            Ok(JsonValue::Null) | Err(_) => Vec::new(),
            Ok(_) => {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "string_lists".to_string(),
                    expected: "an array",
                }));
            }
        },
        loader: match entry.field("loader") {
            Ok(JsonValue::String(s)) => Some(s.clone()),
            Ok(JsonValue::Null) | Err(_) => None,
            Ok(_) => {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "loader".to_string(),
                    expected: "a string or null",
                }));
            }
        },
        nullable_result: read_optional_bool(entry, "nullable_result")?,
        borrowed_array_length: match entry.field("borrowed_array_length") {
            Ok(JsonValue::String(s)) => Some(s.clone()),
            Ok(JsonValue::Null) | Err(_) => None,
            Ok(_) => {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "borrowed_array_length".to_string(),
                    expected: "a string or null",
                }));
            }
        },
        out_string: read_optional_bool(entry, "out_string")?,
        owned_buffer: owned.0,
        owned_destroy: owned.1,
        context_setter_for: match entry.field("context_setter_for")? {
            JsonValue::Null => None,
            other => Some(
                other
                    .as_str()
                    .ok_or(ImportManifestError::Json(JsonError::WrongType {
                        field: "context_setter_for".to_string(),
                        expected: "a string or null",
                    }))?
                    .to_string(),
            ),
        },
        result_is_function_pointer: entry.bool_field("function_pointer_result")?,
        releases_kept: match entry
            .as_object()
            .and_then(|object| object.get("releases_kept"))
        {
            Some(_) => Some(entry.string_field("releases_kept")?.to_string()),
            None => None,
        },
        field_read: match entry
            .as_object()
            .and_then(|object| object.get("field_read"))
        {
            Some(read) => {
                let kind = match read.as_object().and_then(|object| object.get("kind")) {
                    None => crate::import::FieldReadKind::ScalarOrHandle,
                    Some(v) if v.as_str() == Some("copied-string") => {
                        crate::import::FieldReadKind::CopiedString
                    }
                    Some(v) if v.as_str() == Some("byte-slice") => {
                        crate::import::FieldReadKind::ByteSlice
                    }
                    Some(v) if v.as_str() == Some("array-element") => {
                        crate::import::FieldReadKind::ArrayElement {
                            double_indirection: false,
                        }
                    }
                    Some(v) if v.as_str() == Some("array-pointer-element") => {
                        crate::import::FieldReadKind::ArrayElement {
                            double_indirection: true,
                        }
                    }
                    Some(_) => {
                        return Err(ImportManifestError::Json(JsonError::WrongType {
                            field: "kind".to_string(),
                            expected: "a field read kind",
                        }));
                    }
                };
                Some(crate::import::FieldRead {
                    field: read.string_field("field")?.to_string(),
                    by_address: read.bool_field("by_address")?,
                    kind,
                })
            }
            None => None,
        },
        callback_table: match entry
            .as_object()
            .and_then(|object| object.get("callback_table"))
        {
            Some(table) => {
                let mut fields = Vec::new();
                for field in table.array_field("fields")? {
                    let callback = match field.as_object().and_then(|object| object.get("callback"))
                    {
                        Some(JsonValue::Null) | None => None,
                        Some(_) => Some(field.string_field("callback")?.to_string()),
                    };
                    fields.push(crate::import::CallbackTableField {
                        field: field.string_field("field")?.to_string(),
                        callback,
                        type_id: read_type_id(field.integer_field("type")?, types, &symbol)?,
                    });
                }
                Some(crate::import::CallbackTable {
                    parameter: table.string_field("parameter")?.to_string(),
                    record: table.string_field("record")?.to_string(),
                    fields,
                })
            }
            None => None,
        },
        upcasts: match entry.as_object().and_then(|object| object.get("upcasts")) {
            Some(_) => entry
                .array_field("upcasts")?
                .iter()
                .map(|name| {
                    name.as_str().map(str::to_string).ok_or_else(|| {
                        ImportManifestError::Json(JsonError::WrongType {
                            field: "upcasts".to_string(),
                            expected: "parameter names",
                        })
                    })
                })
                .collect::<Result<_, _>>()?,
            None => Default::default(),
        },
        written: match entry.as_object().and_then(|object| object.get("written")) {
            Some(written) => Some(crate::annotation::WrittenBuffer {
                parameter: written.string_field("parameter")?.to_string(),
                length: written.string_field("length")?.to_string(),
                capacity: u64::try_from(written.integer_field("capacity")?).map_err(|_| {
                    ImportManifestError::Json(JsonError::WrongType {
                        field: "capacity".to_string(),
                        expected: "a positive element count",
                    })
                })?,
                length_in: match written
                    .as_object()
                    .and_then(|object| object.get("length_in"))
                {
                    None => crate::annotation::WrittenLengthIn::Zero,
                    Some(value) if value.as_str() == Some("capacity") => {
                        crate::annotation::WrittenLengthIn::Capacity
                    }
                    Some(_) => {
                        return Err(ImportManifestError::Json(JsonError::WrongType {
                            field: "length_in".to_string(),
                            expected: "\"capacity\"",
                        }))
                    }
                },
            }),
            None => None,
        },
        origin: AbiSourceOrigin {
            file: origin_value.string_field("file")?.to_string(),
            line: u32::try_from(origin_value.integer_field("line")?).map_err(|_| {
                ImportManifestError::Json(JsonError::WrongType {
                    field: "line".to_string(),
                    expected: "a non-negative 32-bit integer",
                })
            })?,
            column: u32::try_from(origin_value.integer_field("column")?).map_err(|_| {
                ImportManifestError::Json(JsonError::WrongType {
                    field: "column".to_string(),
                    expected: "a non-negative 32-bit integer",
                })
            })?,
        },
        parameters,
        symbol,
    })
}

/// A callback's parameter and result ids, which are positions in the same
/// table and are checked against it by the caller's `read_type_id`.
fn callback_type_index(raw: i64) -> Result<AbiTypeId, ImportManifestError> {
    usize::try_from(raw).map(AbiTypeId).map_err(|_| {
        ImportManifestError::Json(JsonError::WrongType {
            field: "type".to_string(),
            expected: "a type index",
        })
    })
}

fn read_owned_buffer(
    value: &JsonValue,
) -> Result<(Option<crate::annotation::OwnedBufferUse>, Option<String>), ImportManifestError> {
    if matches!(value, JsonValue::Null) {
        return Ok((None, None));
    }
    let role = value.string_field("role")?;
    let role = crate::annotation::BufferRole::from_keyword(role).ok_or_else(|| {
        ImportManifestError::UnsupportedTypeKind {
            kind: role.to_string(),
        }
    })?;
    Ok((
        Some(crate::annotation::OwnedBufferUse {
            domain: value.string_field("domain")?.to_string(),
            role,
            length: value.string_field("length")?.to_string(),
            capacity: match value.field("capacity")? {
                JsonValue::Null => None,
                other => Some(
                    other
                        .as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "capacity".to_string(),
                            expected: "a string",
                        }))?
                        .to_string(),
                ),
            },
        }),
        Some(value.string_field("destroy")?.to_string()),
    ))
}

fn read_buffers(
    value: &JsonValue,
) -> Result<Vec<crate::annotation::BufferUse>, ImportManifestError> {
    let pairing = |value: &JsonValue| -> Result<_, ImportManifestError> {
        Ok(crate::annotation::BufferUse {
            parameter: value.string_field("parameter")?.to_string(),
            length: value.string_field("length")?.to_string(),
        })
    };
    match value {
        JsonValue::Null => Ok(Vec::new()),
        JsonValue::Array(several) => several.iter().map(pairing).collect(),
        one => Ok(vec![pairing(one)?]),
    }
}

fn read_callback(
    value: &JsonValue,
) -> Result<Option<crate::annotation::CallbackUse>, ImportManifestError> {
    if matches!(value, JsonValue::Null) {
        return Ok(None);
    }
    let optional_name = |field: &str| -> Result<Option<String>, ImportManifestError> {
        match value.field(field)? {
            JsonValue::Null => Ok(None),
            other => Ok(Some(
                other
                    .as_str()
                    .ok_or(ImportManifestError::Json(JsonError::WrongType {
                        field: field.to_string(),
                        expected: "a string or null",
                    }))?
                    .to_string(),
            )),
        }
    };
    let context = match value.field("context")? {
        JsonValue::Null => None,
        context => Some(match context.string_field("kind")? {
            "parameter" => crate::annotation::CallbackContext::Parameter(
                context.string_field("name")?.to_string(),
            ),
            "keeper" => crate::annotation::CallbackContext::Keeper,
            _ => {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "context.kind".to_string(),
                    expected: "\"parameter\" or \"keeper\"",
                }))
            }
        }),
    };
    let context_slot = match value
        .as_object()
        .and_then(|object| object.get("context_slot"))
    {
        None | Some(JsonValue::Null) => None,
        Some(slot) => Some(match slot.as_str() {
            Some("first") => crate::CallbackContextSlot::First,
            Some("last") => crate::CallbackContextSlot::Last,
            _ => {
                return Err(ImportManifestError::Json(JsonError::WrongType {
                    field: "context_slot".to_string(),
                    expected: "\"first\" or \"last\"",
                }))
            }
        }),
    };
    Ok(Some(crate::annotation::CallbackUse {
        context_slot,
        parameters: {
            let mut names = Vec::new();
            for name in value.array_field("parameters")? {
                names.push(
                    name.as_str()
                        .ok_or(ImportManifestError::Json(JsonError::WrongType {
                            field: "parameters".to_string(),
                            expected: "a string",
                        }))?
                        .to_string(),
                );
            }
            names
        },
        context,
        kept_by: optional_name("kept_by")?,
        context_setter: optional_name("context_setter")?,
        string_lists: {
            let mut positions = std::collections::BTreeSet::new();
            for position in value.array_field("string_lists")? {
                let position = position
                    .as_i64()
                    .and_then(|position| usize::try_from(position).ok())
                    .ok_or(ImportManifestError::Json(JsonError::WrongType {
                        field: "string_lists".to_string(),
                        expected: "a position",
                    }))?;
                positions.insert(position);
            }
            positions
        },
        strings: {
            let mut positions = std::collections::BTreeSet::new();
            for position in value.array_field("strings")? {
                let position = position
                    .as_i64()
                    .and_then(|position| usize::try_from(position).ok())
                    .ok_or(ImportManifestError::Json(JsonError::WrongType {
                        field: "strings".to_string(),
                        expected: "a position",
                    }))?;
                positions.insert(position);
            }
            positions
        },
    }))
}

fn read_handle(
    value: &JsonValue,
) -> Result<Option<crate::annotation::HandleUse>, ImportManifestError> {
    if matches!(value, JsonValue::Null) {
        return Ok(None);
    }
    let role = value.string_field("role")?;
    let role = match role {
        "produces" => crate::annotation::HandleRole::Produces,
        "borrows" => crate::annotation::HandleRole::Borrows,
        "consumes" => crate::annotation::HandleRole::Consumes,
        other => {
            return Err(ImportManifestError::UnknownHandleRole {
                role: other.to_string(),
            })
        }
    };
    Ok(Some(crate::annotation::HandleUse {
        domain: value.string_field("domain")?.to_string(),
        role,
    }))
}

fn read_type_id(
    raw: i64,
    types: &AbiTypeTable,
    symbol: &str,
) -> Result<AbiTypeId, ImportManifestError> {
    let index = usize::try_from(raw)
        .ok()
        .filter(|index| *index < types.len());
    index
        .map(AbiTypeId)
        .ok_or(ImportManifestError::DanglingTypeId {
            symbol: symbol.to_string(),
            id: raw,
        })
}

fn read_error(value: &JsonValue) -> Result<ImportErrorConvention, ImportManifestError> {
    Ok(match value.string_field("kind")? {
        "infallible" => ImportErrorConvention::Infallible,
        "status" => ImportErrorConvention::Status {
            success: read_integers(value, "success")?,
            failure: read_integers(value, "failure")?,
            out_parameter: value.string_field("out")?.to_string(),
        },
        other => {
            return Err(ImportManifestError::UnknownErrorKind {
                kind: other.to_string(),
            })
        }
    })
}

fn read_integers(value: &JsonValue, field: &str) -> Result<Vec<i64>, ImportManifestError> {
    value
        .array_field(field)?
        .iter()
        .map(|item| {
            item.as_i64()
                .ok_or(ImportManifestError::Json(JsonError::WrongType {
                    field: field.to_string(),
                    expected: "integer",
                }))
        })
        .collect()
}

fn quoted(text: &str) -> String {
    format!("\"{}\"", escape(text))
}

/// Why an import manifest could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ImportManifestError {
    Json(JsonError),
    UnknownSchema {
        found: String,
    },
    UnsupportedVersion {
        found: i64,
    },
    UnknownTarget {
        triple: String,
    },
    UnknownScalar {
        name: String,
    },
    UnsupportedTypeKind {
        kind: String,
    },
    UnknownConvention {
        convention: String,
    },
    UnknownErrorKind {
        kind: String,
    },
    UnknownHandleRole {
        role: String,
    },
    TypeTableOutOfOrder {
        expected: usize,
        found: i64,
    },
    DanglingTypeId {
        symbol: String,
        id: i64,
    },
    InvalidConstant {
        name: String,
        reason: &'static str,
    },
    FingerprintMismatch {
        field: &'static str,
        recorded: String,
        actual: String,
    },
    AliasMismatch {
        recorded: String,
        actual: String,
    },
    StaleInterface {
        alias: String,
        recorded: String,
        actual: String,
    },
}

impl ImportManifestError {
    /// The registered diagnostic code.
    pub const fn diagnostic_code(&self) -> &'static str {
        "A1009"
    }
}

impl From<JsonError> for ImportManifestError {
    fn from(error: JsonError) -> Self {
        Self::Json(error)
    }
}

impl std::fmt::Display for ImportManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(error) => write!(f, "the import manifest is not readable: {error}"),
            Self::UnknownSchema { found } => write!(
                f,
                "'{found}' is not an import manifest; expected schema '{IMPORT_MANIFEST_SCHEMA}'"
            ),
            Self::UnsupportedVersion { found } => write!(
                f,
                "import manifest schema version {found} is not supported; this compiler reads \
                 version {IMPORT_MANIFEST_SCHEMA_VERSION}"
            ),
            Self::UnknownTarget { triple } => {
                write!(f, "the import manifest names unknown target '{triple}'")
            }
            Self::UnknownScalar { name } => {
                write!(f, "the import manifest names unknown scalar '{name}'")
            }
            Self::UnsupportedTypeKind { kind } => write!(
                f,
                "the import manifest carries a '{kind}' type, which this compiler cannot read back"
            ),
            Self::UnknownConvention { convention } => write!(
                f,
                "the import manifest names calling convention '{convention}'"
            ),
            Self::UnknownErrorKind { kind } => {
                write!(f, "the import manifest names error convention '{kind}'")
            }
            Self::UnknownHandleRole { role } => {
                write!(f, "the import manifest names handle role '{role}'")
            }
            Self::TypeTableOutOfOrder { expected, found } => write!(
                f,
                "the import manifest's type table is out of order: position {expected} carries \
                 id {found}"
            ),
            Self::DanglingTypeId { symbol, id } => write!(
                f,
                "routine '{symbol}' references type id {id}, which the manifest's table does not \
                 define"
            ),
            Self::InvalidConstant { name, reason } => {
                write!(f, "the import manifest's constant '{name}' {reason}")
            }
            Self::FingerprintMismatch {
                field,
                recorded,
                actual,
            } => write!(
                f,
                "the import manifest's recorded {field} fingerprint {recorded} does not match its \
                 own contents ({actual}); the file was edited or truncated"
            ),
            Self::AliasMismatch { recorded, actual } => write!(
                f,
                "the checked-in import manifest is for alias '{recorded}', but the build produced \
                 '{actual}'"
            ),
            Self::StaleInterface {
                alias,
                recorded,
                actual,
            } => write!(
                f,
                "the checked-in import manifest for '{alias}' is stale: it records interface \
                 {recorded} and the provider now yields {actual}; re-run `fol tool bind c`"
            ),
        }
    }
}

impl std::error::Error for ImportManifestError {}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> fol_types::ResolvedTarget {
        fol_types::ResolvedTarget::resolve("x86_64-unknown-linux-gnu").expect("certified target")
    }

    fn scalar_manifest() -> ImportManifest {
        let mut types = AbiTypeTable::new();
        let i32_id = types.intern_int(fol_types::IntWidth::I32);
        let out_id = types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Mutable,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        // Interned but unreferenced, which is the shape the table has when a
        // header declares a void-returning routine the overlay does not select.
        types.intern(AbiType::Void);

        ImportManifest {
            interface: ImportedInterface {
                alias: "c_math".to_string(),
                type_aliases: Default::default(),
                constants: Default::default(),
                target: target(),
                types,
                routines: vec![
                    ImportedRoutine {
                        symbol: "c_math_add_one".to_string(),
                        fol_name: "add_one".to_string(),
                        convention: AbiCallingConvention::C,
                        parameters: vec![AbiParameter {
                            name: "value".to_string(),
                            type_id: i32_id,
                            direction: AbiDirection::In,
                        }],
                        result: i32_id,
                        error: ImportErrorConvention::Infallible,
                        effects: ImportEffects::default(),
                        handle: None,
                        callback: None,
                        buffers: Vec::new(),
                        strings: Default::default(),
                        string_lists: Default::default(),
                        loader: None,
                        nullable_result: false,
                        borrowed_array_length: None,
                        out_string: false,
                        handle_borrows: Default::default(),
                        pass_null: Default::default(),
                        owned_buffer: None,
                        owned_destroy: None,
                        context_setter_for: None,
                        result_is_function_pointer: false,
                        releases_kept: None,
                        field_read: None,
                        written: None,
                        upcasts: Default::default(),
                        callback_table: None,
                        origin: AbiSourceOrigin {
                            file: "native/c_math.h".to_string(),
                            line: 7,
                            column: 5,
                        },
                    },
                    ImportedRoutine {
                        symbol: "c_math_checked_div".to_string(),
                        fol_name: "checked_div".to_string(),
                        convention: AbiCallingConvention::C,
                        parameters: vec![
                            AbiParameter {
                                name: "lhs".to_string(),
                                type_id: i32_id,
                                direction: AbiDirection::In,
                            },
                            AbiParameter {
                                name: "result".to_string(),
                                type_id: out_id,
                                direction: AbiDirection::Out,
                            },
                        ],
                        result: i32_id,
                        error: ImportErrorConvention::Status {
                            success: vec![0],
                            failure: vec![1, 2],
                            out_parameter: "result".to_string(),
                        },
                        effects: ImportEffects {
                            allocates: true,
                            hosted: false,
                        },
                        handle: None,
                        callback: None,
                        buffers: Vec::new(),
                        strings: Default::default(),
                        string_lists: Default::default(),
                        loader: None,
                        nullable_result: false,
                        borrowed_array_length: None,
                        out_string: false,
                        handle_borrows: Default::default(),
                        pass_null: Default::default(),
                        owned_buffer: None,
                        owned_destroy: None,
                        context_setter_for: None,
                        result_is_function_pointer: false,
                        releases_kept: None,
                        field_read: None,
                        written: None,
                        upcasts: Default::default(),
                        callback_table: None,
                        origin: AbiSourceOrigin {
                            file: "native/c_math.h".to_string(),
                            line: 11,
                            column: 5,
                        },
                    },
                ],
            },
            provenance: ImportProvenance {
                header: "native/c_math.h".to_string(),
                header_digest: digest(b"int c_math_add_one(int);\n"),
                provider: "native/libc_math.a".to_string(),
                provider_digest: digest(b"!<arch>\n"),
                provider_dependencies: Vec::new(),
                provider_kind: "static".to_string(),
                contract_digest: Some(digest(b"{\"routines\":[]}")),
                compiler: "/usr/bin/gcc".to_string(),
                compiler_digest: "0f1e2d3c4b5a6978".to_string(),
                includes: Vec::new(),
                target: "x86_64-unknown-linux-gnu".to_string(),
                dialect: "c17".to_string(),
                include_roots: vec!["native".to_string()],
                system_include_roots: Vec::new(),
                defines: vec!["NDEBUG".to_string(), "WIDTH=64".to_string()],
                sysroot: None,
                components: vec!["parc=0f52aee".to_string(), "linc=38f73db".to_string()],
            },
        }
    }

    #[test]
    fn a_manifest_round_trips_through_its_canonical_json() {
        let manifest = scalar_manifest();
        let document = manifest.canonical_json();

        let parsed = ImportManifest::parse(&document).expect("a written manifest should read back");
        assert_eq!(parsed, manifest);
        // And the second rendering is byte-identical, which is what makes the
        // file comparable rather than merely equivalent.
        assert_eq!(parsed.canonical_json(), document);
    }

    #[test]
    fn the_interface_fingerprint_ignores_how_the_surface_was_produced() {
        let manifest = scalar_manifest();
        let mut rebuilt = manifest.clone();
        rebuilt.provenance.compiler = "/usr/bin/clang".to_string();
        rebuilt.provenance.components = vec!["parc=deadbee".to_string()];

        assert_eq!(
            manifest.interface_fingerprint(),
            rebuilt.interface_fingerprint(),
            "a different compiler does not change what a FOL caller sees"
        );
        assert_ne!(
            manifest.provenance_fingerprint(),
            rebuilt.provenance_fingerprint(),
            "but it does change cache identity"
        );
        assert_eq!(manifest.verify_against(&rebuilt), Ok(()));
    }

    #[test]
    fn a_changed_signature_changes_the_interface_fingerprint() {
        let manifest = scalar_manifest();
        let mut changed = manifest.clone();
        changed.interface.routines[0].parameters.clear();

        assert_ne!(
            manifest.interface_fingerprint(),
            changed.interface_fingerprint()
        );
        assert!(matches!(
            manifest.verify_against(&changed),
            Err(ImportManifestError::StaleInterface { .. })
        ));
    }

    #[test]
    fn routine_order_in_the_file_does_not_change_the_fingerprint() {
        let manifest = scalar_manifest();
        let mut reordered = manifest.clone();
        reordered.interface.routines.reverse();

        assert_eq!(
            manifest.interface_fingerprint(),
            reordered.interface_fingerprint(),
            "declaration order is not an ABI fact"
        );
    }

    #[test]
    fn a_hand_edited_manifest_is_refused() {
        let manifest = scalar_manifest();
        // Change a name without recomputing the fingerprint, which is exactly
        // what editing the generated file by hand looks like.
        let document = manifest
            .canonical_json()
            .replace("\"add_one\"", "\"add_two\"");

        assert!(matches!(
            ImportManifest::parse(&document),
            Err(ImportManifestError::FingerprintMismatch {
                field: "interface",
                ..
            })
        ));
    }

    #[test]
    fn a_manifest_from_another_schema_or_version_is_refused() {
        let manifest = scalar_manifest();
        let document = manifest.canonical_json();

        let wrong_schema = document.replace(IMPORT_MANIFEST_SCHEMA, "fol.abi.export");
        assert!(matches!(
            ImportManifest::parse(&wrong_schema),
            Err(ImportManifestError::UnknownSchema { .. })
        ));

        let wrong_version = document.replace("\"schema_version\":1", "\"schema_version\":2");
        assert!(matches!(
            ImportManifest::parse(&wrong_version),
            Err(ImportManifestError::UnsupportedVersion { found: 2 })
        ));
    }

    #[test]
    fn a_routine_referencing_a_missing_type_is_refused() {
        let manifest = scalar_manifest();
        let document = manifest
            .canonical_json()
            .replace("\"result\":0", "\"result\":99");

        assert!(matches!(
            ImportManifest::parse(&document),
            Err(ImportManifestError::DanglingTypeId { .. })
                | Err(ImportManifestError::FingerprintMismatch { .. })
        ));
    }

    #[test]
    fn an_alias_mismatch_is_reported_before_the_fingerprint() {
        let manifest = scalar_manifest();
        let mut other = manifest.clone();
        other.interface.alias = "c_string".to_string();

        assert_eq!(
            manifest.verify_against(&other),
            Err(ImportManifestError::AliasMismatch {
                recorded: "c_math".to_string(),
                actual: "c_string".to_string(),
            })
        );
    }

    #[test]
    fn the_status_mapping_survives_the_round_trip_intact() {
        let manifest = scalar_manifest();
        let parsed =
            ImportManifest::parse(&manifest.canonical_json()).expect("manifest should read back");
        let routine = parsed
            .interface
            .routine("checked_div")
            .expect("the status routine should be present");

        assert_eq!(
            routine.error,
            ImportErrorConvention::Status {
                success: vec![0],
                failure: vec![1, 2],
                out_parameter: "result".to_string(),
            }
        );
        assert_eq!(routine.out_parameter_index(), Some(1));
        assert!(routine.effects.allocates);
        assert_eq!(routine.origin.line, 11);
    }

    /// A handle domain survives the round trip and is part of the interface.
    ///
    /// Being *in the interface* rather than the provenance is the point: a
    /// routine that changes from borrowing a handle to consuming it changes who
    /// owes the release, so every caller must be recompiled against it. That
    /// only happens if the change moves the interface fingerprint.
    #[test]
    fn a_handle_domain_round_trips_and_moves_the_interface_fingerprint() {
        let mut manifest = scalar_manifest();
        let handle = manifest.interface.types.intern(AbiType::OpaqueHandle {
            name: "Widget".to_string(),
        });
        manifest.interface.routines[0].result = handle;
        manifest.interface.routines[0].handle = Some(crate::annotation::HandleUse {
            domain: "Widget".to_string(),
            role: crate::annotation::HandleRole::Produces,
        });

        let parsed =
            ImportManifest::parse(&manifest.canonical_json()).expect("manifest should read back");
        let routine = parsed
            .interface
            .routine("add_one")
            .expect("the producer should be present");
        assert_eq!(
            routine.handle,
            Some(crate::annotation::HandleUse {
                domain: "Widget".to_string(),
                role: crate::annotation::HandleRole::Produces,
            })
        );

        let mut borrowing = manifest.clone();
        borrowing.interface.routines[0].handle = Some(crate::annotation::HandleUse {
            domain: "Widget".to_string(),
            role: crate::annotation::HandleRole::Borrows,
        });
        assert_ne!(
            manifest.interface_fingerprint(),
            borrowing.interface_fingerprint(),
            "changing who owes the release must move the interface fingerprint"
        );
    }

    #[test]
    fn buffers_round_trip_as_null_one_object_or_a_list() {
        let pairing = |parameter: &str, length: &str| crate::annotation::BufferUse {
            parameter: parameter.to_string(),
            length: length.to_string(),
        };
        for (buffers, spelled) in [
            (vec![], "\"buffer\":null"),
            (
                vec![pairing("in", "inlen")],
                "\"buffer\":{\"length\":\"inlen\",\"parameter\":\"in\"}",
            ),
            (
                vec![pairing("out", "outlen"), pairing("in", "inlen")],
                "\"buffer\":[{\"length\":\"outlen\",\"parameter\":\"out\"},\
                 {\"length\":\"inlen\",\"parameter\":\"in\"}]",
            ),
        ] {
            let mut manifest = scalar_manifest();
            manifest.interface.routines[0].buffers = buffers;
            let document = manifest.canonical_json();
            assert!(document.contains(spelled), "{document}");
            let parsed = ImportManifest::parse(&document).expect("manifest should read back");
            assert_eq!(parsed, manifest);
        }
    }

    #[test]
    fn a_release_of_kept_callbacks_round_trips_and_is_absent_otherwise() {
        let plain = scalar_manifest();
        assert!(!plain.canonical_json().contains("releases_kept"));
        let mut manifest = plain;
        manifest.interface.routines[0].releases_kept = Some("handle".to_string());
        let document = manifest.canonical_json();
        assert!(
            document.contains("\"releases_kept\":\"handle\""),
            "{document}"
        );
        let parsed = ImportManifest::parse(&document).expect("manifest should read back");
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn a_record_keeper_round_trips_and_is_absent_otherwise() {
        use crate::types::CallbackContextSlot;
        let mut manifest = scalar_manifest();
        let void = manifest.interface.types.intern(AbiType::Void);
        manifest.interface.types.intern(AbiType::Callback {
            parameters: Vec::new(),
            result: void,
            context: CallbackContextSlot::First,
            keeper_record: Some("uv_timer_s".to_string()),
        });
        let document = manifest.canonical_json();
        assert!(
            document.contains("\"keeper_record\":\"uv_timer_s\""),
            "{document}"
        );
        let parsed = ImportManifest::parse(&document).expect("manifest should read back");
        assert_eq!(parsed, manifest);
        assert!(!scalar_manifest().canonical_json().contains("keeper_record"));
    }

    #[test]
    fn a_raised_record_alignment_round_trips_and_is_absent_otherwise() {
        let mut manifest = scalar_manifest();
        let byte = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::U8)));
        manifest.interface.types.intern(AbiType::Record {
            name: "hash_state".to_string(),
            fields: vec![crate::types::AbiField {
                name: "opaque".to_string(),
                type_id: byte,
            }],
            align: Some(64),
        });
        let document = manifest.canonical_json();
        assert!(document.contains("\"align\":64"), "{document}");
        let parsed = ImportManifest::parse(&document).expect("manifest should read back");
        assert_eq!(parsed, manifest);
        assert_eq!(parsed.interface.record_alignment("hash_state"), Some(64));
        assert!(!scalar_manifest().canonical_json().contains("\"align\""));
    }

    #[test]
    fn each_callback_context_slot_round_trips_and_first_keeps_its_bytes() {
        use crate::types::CallbackContextSlot;
        for slot in [
            CallbackContextSlot::Absent,
            CallbackContextSlot::First,
            CallbackContextSlot::Last,
        ] {
            let mut manifest = scalar_manifest();
            let int = manifest
                .interface
                .types
                .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I32)));
            manifest.interface.types.intern(AbiType::Callback {
                parameters: vec![int],
                result: int,
                context: slot,
                keeper_record: None,
            });
            let document = manifest.canonical_json();
            assert_eq!(
                document.contains("context_last"),
                slot == CallbackContextSlot::Last
            );
            let parsed = ImportManifest::parse(&document).expect("manifest should read back");
            assert_eq!(parsed, manifest, "{slot:?}");
        }
    }

    #[test]
    fn a_record_typedef_round_trips_and_is_absent_when_unused() {
        let plain = scalar_manifest();
        assert!(!plain.canonical_json().contains("type_aliases"));

        let mut manifest = plain.clone();
        let int = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I32)));
        let record = manifest.interface.types.intern(AbiType::Record {
            name: "point_s".to_string(),
            fields: vec![crate::types::AbiField {
                name: "x".to_string(),
                type_id: int,
            }],
            align: None,
        });
        manifest
            .interface
            .type_aliases
            .insert("point_t".to_string(), record);

        let parsed =
            ImportManifest::parse(&manifest.canonical_json()).expect("manifest should read back");
        assert_eq!(parsed, manifest);
        assert_eq!(
            parsed.interface.record_aliases().collect::<Vec<_>>(),
            [("point_t", "point_s")]
        );
        assert_ne!(
            plain.interface_fingerprint(),
            manifest.interface_fingerprint()
        );
    }

    /// A manifest carrying the enumerators of a `u64` enum and an `i64` one,
    /// at both ends of the range a C enum can span.
    fn enum_manifest() -> ImportManifest {
        let mut manifest = scalar_manifest();
        let unsigned = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::U64)));
        let signed = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::I64)));
        for (name, type_id, value) in [
            ("GREEN", unsigned, 4),
            ("WIDEST", unsigned, i128::from(u64::MAX)),
            ("DOWN", signed, -2),
            ("LOWEST", signed, i128::from(i64::MIN)),
        ] {
            manifest.interface.constants.insert(
                name.to_string(),
                crate::import::ImportedConstant { type_id, value },
            );
        }
        manifest
    }

    #[test]
    fn enumerator_constants_round_trip_and_are_absent_when_unused() {
        let plain = scalar_manifest();
        assert!(!plain.canonical_json().contains("constants"));

        let manifest = enum_manifest();
        let document = manifest.canonical_json();
        assert!(
            document.contains("\"value\":\"18446744073709551615\""),
            "{document}"
        );
        assert!(
            document.contains("\"value\":\"-9223372036854775808\""),
            "{document}"
        );
        let parsed = ImportManifest::parse(&document).expect("manifest should read back");
        assert_eq!(parsed, manifest);
        assert_eq!(parsed.canonical_json(), document);
        assert_eq!(
            parsed.interface.constants.get("DOWN").map(|c| c.value),
            Some(-2)
        );
        assert_ne!(
            plain.interface_fingerprint(),
            manifest.interface_fingerprint(),
            "a changed enumerator is a changed interface"
        );
    }

    #[test]
    fn a_changed_enumerator_value_moves_the_interface_fingerprint() {
        let manifest = enum_manifest();
        let mut changed = manifest.clone();
        if let Some(constant) = changed.interface.constants.get_mut("GREEN") {
            constant.value = 5;
        }
        assert!(matches!(
            manifest.verify_against(&changed),
            Err(ImportManifestError::StaleInterface { .. })
        ));
    }

    #[test]
    fn a_constant_its_storage_cannot_hold_is_refused_on_read() {
        let mut manifest = enum_manifest();
        let narrow = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::U8)));
        let float = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Float(
                fol_types::FloatWidth::F64,
            )));
        for (type_id, value) in [(narrow, 256), (narrow, -1), (float, 1)] {
            let mut bad = manifest.clone();
            bad.interface.constants.insert(
                "BAD".to_string(),
                crate::import::ImportedConstant { type_id, value },
            );
            assert!(
                matches!(
                    ImportManifest::parse(&bad.canonical_json()),
                    Err(ImportManifestError::InvalidConstant { .. })
                ),
                "{value} at type {type_id:?}"
            );
        }
        manifest.interface.constants.insert(
            "EDGE".to_string(),
            crate::import::ImportedConstant {
                type_id: narrow,
                value: 255,
            },
        );
        assert!(ImportManifest::parse(&manifest.canonical_json()).is_ok());
    }

    #[test]
    fn manifest_path_lives_under_dot_fol_abi_and_stale_input_tracks_contract_compiler_and_target() {
        let root = std::path::Path::new("/tmp/pkg");
        assert_eq!(
            import_manifest_path(root, "win"),
            root.join(".fol").join("abi").join("win.folabi.json")
        );

        let manifest = scalar_manifest();
        let empty = std::collections::BTreeMap::new();
        assert_eq!(
            manifest.stale_input(
                &manifest.provenance.header_digest,
                manifest.provenance.contract_digest.as_deref(),
                &manifest.provenance.provider_digest,
                &empty,
                &[],
                Some(&manifest.provenance.compiler_digest),
                Some(&manifest.provenance.target),
            ),
            None
        );
        assert_eq!(
            manifest
                .stale_input(
                    &manifest.provenance.header_digest,
                    Some("changed-contract"),
                    &manifest.provenance.provider_digest,
                    &empty,
                    &[],
                    Some(&manifest.provenance.compiler_digest),
                    Some(&manifest.provenance.target),
                )
                .map(|s| s.input),
            Some("build.fol contract")
        );
        assert_eq!(
            manifest
                .stale_input(
                    &manifest.provenance.header_digest,
                    manifest.provenance.contract_digest.as_deref(),
                    &manifest.provenance.provider_digest,
                    &empty,
                    &[],
                    Some("other-compiler"),
                    Some(&manifest.provenance.target),
                )
                .map(|s| s.input),
            Some("compiler")
        );
        assert_eq!(
            manifest
                .stale_input(
                    &manifest.provenance.header_digest,
                    manifest.provenance.contract_digest.as_deref(),
                    &manifest.provenance.provider_digest,
                    &empty,
                    &[],
                    Some(&manifest.provenance.compiler_digest),
                    Some("x86_64-unknown-linux-musl"),
                )
                .map(|s| s.input),
            Some("target")
        );
    }

    #[test]
    fn v4_zero_native_types_and_routine_fields_round_trip() {
        let mut manifest = scalar_manifest();
        let u32_ty = manifest
            .interface
            .types
            .intern(AbiType::Scalar(AbiScalar::Int(fol_types::IntWidth::U32)));
        let raw_slice = manifest.interface.types.intern(AbiType::RawSlice {
            element: u32_ty,
            mutability: crate::AbiMutability::Const,
        });
        let offset_ptr = manifest.interface.types.intern(AbiType::OffsetPointer);
        let copied_slice = manifest
            .interface
            .types
            .intern(AbiType::CopiedSlice { element: u32_ty });

        let base = manifest.interface.routines[0].clone();
        let mut r1 = base.clone();
        r1.fol_name = "r_raw_and_offset".to_string();
        r1.symbol = "r_raw_and_offset".to_string();
        r1.parameters = vec![
            crate::AbiParameter {
                name: "data".to_string(),
                type_id: raw_slice,
                direction: crate::AbiDirection::In,
            },
            crate::AbiParameter {
                name: "offset".to_string(),
                type_id: offset_ptr,
                direction: crate::AbiDirection::In,
            },
        ];
        r1.result = copied_slice;
        r1.nullable_result = true;
        r1.borrowed_array_length = Some("len".to_string());
        r1.out_string = true;
        r1.field_read = Some(crate::import::FieldRead {
            field: "items".to_string(),
            by_address: false,
            kind: crate::import::FieldReadKind::ArrayElement {
                double_indirection: true,
            },
        });
        manifest.interface.routines.push(r1);

        for (idx, kind) in [
            crate::import::FieldReadKind::CopiedString,
            crate::import::FieldReadKind::ByteSlice,
            crate::import::FieldReadKind::ArrayElement {
                double_indirection: false,
            },
        ]
        .into_iter()
        .enumerate()
        {
            let mut rf = base.clone();
            rf.fol_name = format!("field_read_{idx}");
            rf.symbol = format!("field_read_{idx}");
            rf.field_read = Some(crate::import::FieldRead {
                field: format!("f{idx}"),
                by_address: false,
                kind,
            });
            manifest.interface.routines.push(rf);
        }

        manifest
            .interface
            .routines
            .sort_by(|a, b| a.fol_name.cmp(&b.fol_name));

        let json = manifest.canonical_json();
        let parsed = ImportManifest::parse(&json).expect("round-trip parse");
        assert_eq!(parsed, manifest);
        assert_eq!(parsed.canonical_json(), json);
    }

    #[test]
    fn import_manifest_rejects_bogus_enums_dangling_types_and_invalid_coercions() {
        let mut manifest = scalar_manifest();
        let i32_id = manifest
            .interface
            .types
            .intern_int(fol_types::IntWidth::I32);
        let ptr_id = manifest.interface.types.intern(AbiType::Pointer {
            target: i32_id,
            mutability: AbiMutability::Const,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        let list_id = manifest
            .interface
            .types
            .intern(AbiType::CStringList { counted: true });
        let rec_id = manifest.interface.types.intern(AbiType::Record {
            name: "State".to_string(),
            fields: vec![crate::types::AbiField {
                name: "x".to_string(),
                type_id: i32_id,
            }],
            align: Some(16),
        });
        let mut routine = manifest.interface.routines[0].clone();
        routine.fol_name = "checked".to_string();
        routine.symbol = "checked".to_string();
        routine.parameters = vec![
            AbiParameter {
                name: "p".to_string(),
                type_id: ptr_id,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "l".to_string(),
                type_id: list_id,
                direction: AbiDirection::In,
            },
            AbiParameter {
                name: "s".to_string(),
                type_id: rec_id,
                direction: AbiDirection::In,
            },
        ];
        manifest.interface.routines.push(routine);
        manifest
            .interface
            .routines
            .sort_by(|a, b| a.fol_name.cmp(&b.fol_name));

        let json = manifest.canonical_json();
        assert!(ImportManifest::parse(&json).is_ok());

        for (old, new) in [
            ("\"mutability\":\"const\"", "\"mutability\":\"bogus\""),
            ("\"nullability\":\"non-null\"", "\"nullability\":\"maybe\""),
            ("\"ownership\":\"borrowed\"", "\"ownership\":\"shared\""),
            ("\"escape\":\"call-scoped\"", "\"escape\":\"forever\""),
            ("\"direction\":\"in\"", "\"direction\":\"sideways\""),
            ("\"counted\":true", "\"counted\":\"yes\""),
            ("\"destructor\":null", "\"destructor\":123"),
            ("\"allocates\":false", "\"allocates\":\"no\""),
            ("\"line\":1", "\"line\":-1"),
            ("\"align\":16", "\"align\":3"),
            ("\"target\":0", "\"target\":999"),
        ] {
            let mutated = json.replacen(old, new, 1);
            assert_ne!(mutated, json, "expected mutation for {old} -> {new}");
            let err = ImportManifest::parse(&mutated)
                .expect_err(&format!("import manifest should reject {new}"));
            assert!(
                !matches!(err, ImportManifestError::FingerprintMismatch { .. }),
                "expected validation error for {new}, got {err:?}"
            );
        }
    }
}
