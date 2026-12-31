//! The `.folabi.json` manifest, its canonical encoding, and the two
//! fingerprints.
//!
//! Canonical encoding is written by hand rather than through a serializer.
//! Section 4.11 requires sorted object keys, semantic arrays in defined order,
//! no insignificant formatting, and byte-identical output across runs -- and a
//! derived serializer gives no guarantee about any of those, so the encoding
//! would depend on a dependency's field order.
//!
//! The two fingerprints exist because a compiler upgrade must not look like an
//! ABI break. `interface_fingerprint` covers only public target ABI facts;
//! `build_fingerprint` covers toolchain, profile, and native inputs.

use crate::interface::{
    AbiErrorContract, AbiFacing, AbiResultPlace, ForeignRoutine, ResolvedAbiSurface,
};
use crate::json::{JsonError, JsonValue};
use crate::types::{AbiScalar, AbiType, AbiTypeId, AbiTypeTable};

/// The schema this manifest is written against.
pub const MANIFEST_SCHEMA: &str = "fol.abi.manifest";
pub const MANIFEST_SCHEMA_VERSION: u32 = 1;

fn escape_json(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            other if (other as u32) < 0x20 => {
                out.push_str(&format!("\\u{:04x}", other as u32));
            }
            other => out.push(other),
        }
    }
    out
}

fn quoted(value: &str) -> String {
    format!("\"{}\"", escape_json(value))
}

fn render_type(id: AbiTypeId, ty: &AbiType) -> String {
    // Keys are emitted in sorted order by hand. A derived serializer would
    // order them by declaration, which is not a property this file can rely on.
    let mut fields: Vec<(String, String)> = vec![
        ("id".to_string(), id.0.to_string()),
        ("kind".to_string(), quoted(ty.kind_name())),
    ];
    match ty {
        AbiType::Scalar(scalar) => {
            fields.push(("c_type".to_string(), quoted(&scalar.c_type())));
            let spelling = match scalar {
                AbiScalar::Int(width) => width.as_str().to_string(),
                AbiScalar::Float(width) => width.as_str().to_string(),
                AbiScalar::Bool => "bol".to_string(),
                AbiScalar::Char => "chr".to_string(),
            };
            fields.push(("scalar".to_string(), quoted(&spelling)));
        }
        AbiType::Void => {}
        AbiType::Pointer {
            target,
            mutability,
            nullability,
            ownership,
            escape,
            destructor,
        } => {
            fields.push((
                "destructor".to_string(),
                destructor
                    .as_ref()
                    .map(|name| quoted(name))
                    .unwrap_or_else(|| "null".to_string()),
            ));
            fields.push(("escape".to_string(), quoted(escape.as_str())));
            fields.push(("mutability".to_string(), quoted(mutability.as_str())));
            fields.push(("nullability".to_string(), quoted(nullability.as_str())));
            fields.push(("ownership".to_string(), quoted(ownership.as_str())));
            fields.push(("target".to_string(), target.0.to_string()));
        }
        AbiType::Record {
            name,
            fields: record_fields,
            align,
        } => {
            let rendered = record_fields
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
            if let Some(align) = align {
                fields.push(("align".to_string(), align.to_string()));
            }
            fields.push(("fields".to_string(), format!("[{rendered}]")));
            fields.push(("name".to_string(), quoted(name)));
        }
        AbiType::Entry {
            name,
            tag,
            variants,
        } => {
            let rendered = variants
                .iter()
                .map(|variant| {
                    format!(
                        "{{\"discriminant\":{},\"name\":{},\"payload\":{}}}",
                        variant.discriminant,
                        quoted(&variant.name),
                        variant
                            .payload
                            .map(|id| id.0.to_string())
                            .unwrap_or_else(|| "null".to_string())
                    )
                })
                .collect::<Vec<_>>()
                .join(",");
            fields.push(("name".to_string(), quoted(name)));
            fields.push(("tag".to_string(), quoted(tag.as_str())));
            fields.push(("variants".to_string(), format!("[{rendered}]")));
        }
        AbiType::BorrowedString | AbiType::OwnedString => {}
        AbiType::Optional { value } => {
            fields.push(("value".to_string(), value.0.to_string()));
        }
        AbiType::OwnedSlice { element } => {
            fields.push(("element".to_string(), element.0.to_string()));
        }
        AbiType::BorrowedSlice {
            element,
            mutability,
        } => {
            fields.push(("element".to_string(), element.0.to_string()));
            fields.push(("mutability".to_string(), quoted(mutability.as_str())));
        }
        AbiType::CString { mutability } => {
            fields.push(("mutability".to_string(), quoted(mutability.as_str())));
        }
        AbiType::CStringList { counted } => {
            fields.push(("counted".to_string(), counted.to_string()));
        }
        AbiType::RawBytes { mutability } => {
            fields.push(("mutability".to_string(), quoted(mutability.as_str())));
        }
        AbiType::RawSlice {
            element,
            mutability,
        } => {
            fields.push(("element".to_string(), element.0.to_string()));
            fields.push(("mutability".to_string(), quoted(mutability.as_str())));
        }
        AbiType::OffsetPointer => {}
        AbiType::CopiedSlice { element } => {
            fields.push(("element".to_string(), element.0.to_string()));
        }
        // No fields of its own: the kind is the whole fact. A copied string
        // has no mutability, because FOL never holds the provider's address.
        AbiType::CopiedString | AbiType::CopiedStringList => {}
        AbiType::Array { element, len } => {
            fields.push(("element".to_string(), element.0.to_string()));
            fields.push(("len".to_string(), len.to_string()));
        }
        AbiType::OpaqueHandle { name } => {
            fields.push(("name".to_string(), quoted(name)));
        }
        AbiType::Callback {
            parameters,
            result,
            context,
            keeper_record,
        } => {
            // Positional, because a callback's parameter order is part of the
            // contract exactly as a routine's is.
            let rendered = parameters
                .iter()
                .map(|id| id.0.to_string())
                .collect::<Vec<_>>()
                .join(",");
            fields.push(("parameters".to_string(), format!("[{rendered}]")));
            fields.push(("result".to_string(), result.0.to_string()));
            // Where the context comes back is part of the call shape: moving
            // it changes which argument the provider reads as the closure.
            let slot = match context {
                crate::CallbackContextSlot::Absent => "absent",
                crate::CallbackContextSlot::First => "first",
                crate::CallbackContextSlot::Last => "last",
            };
            fields.push(("context".to_string(), quoted(slot)));
            fields.push((
                "keeper_record".to_string(),
                keeper_record
                    .as_deref()
                    .map_or_else(|| "null".to_string(), quoted),
            ));
        }
    }
    fields.sort_by(|left, right| left.0.cmp(&right.0));
    let body = fields
        .into_iter()
        .map(|(key, value)| format!("{}:{value}", quoted(&key)))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{body}}}")
}

fn render_routine(routine: &ForeignRoutine) -> String {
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
    let error = match &routine.error {
        AbiErrorContract::Infallible => "null".to_string(),
        AbiErrorContract::Recoverable { error_type } => error_type.0.to_string(),
    };
    let facing = match routine.facing {
        AbiFacing::Export => "export",
        AbiFacing::Import => "import",
    };
    // Sorted keys, and `parameters` kept in declaration order because argument
    // order is part of the ABI.
    // A handle is part of the public contract -- it says who releases what --
    // so it belongs in the fingerprinted body rather than beside it.
    let handle = match &routine.handle {
        Some(use_) => format!(
            "{{\"domain\":{},\"role\":{}}}",
            quoted(&use_.domain),
            quoted(use_.role.as_str())
        ),
        None => "null".to_string(),
    };
    // Only a place that is not the usual one is written.
    let place = match routine.result_place {
        AbiResultPlace::OutPointer => String::new(),
        other => format!(",\"result_place\":{}", quoted(other.as_str())),
    };
    format!(
        "{{\"convention\":{},\"error\":{error},\"facing\":{},\"fol_path\":{},\
         \"handle\":{handle},\"parameters\":[{parameters}],\"result\":{}{place},\"symbol\":{}}}",
        quoted(routine.convention.as_str()),
        quoted(facing),
        quoted(&routine.fol_path),
        routine.result.0,
        quoted(&routine.symbol)
    )
}

/// The canonical JSON for a surface's *interface* facts.
///
/// Deliberately excludes anything about how it was built: this is the input to
/// `interface_fingerprint`, and a compiler upgrade must not move it.
pub fn canonical_interface_json(surface: &ResolvedAbiSurface) -> String {
    let types = surface
        .interface
        .types
        .iter()
        .map(|(id, ty)| render_type(id, ty))
        .collect::<Vec<_>>()
        .join(",");
    // Routines are sorted by symbol: declaration order is not an ABI fact, and
    // reordering two exports in a source file must not change the fingerprint.
    let mut routines: Vec<&ForeignRoutine> = surface.interface.routines.iter().collect();
    routines.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    let routines = routines
        .into_iter()
        .map(render_routine)
        .collect::<Vec<_>>()
        .join(",");

    let mut releases: Vec<&crate::interface::AbiRelease> =
        surface.interface.releases.iter().collect();
    releases.sort_by(|left, right| left.symbol.cmp(&right.symbol));
    let releases: Vec<String> = releases
        .into_iter()
        .map(|one| {
            format!(
                "{{\"symbol\":{},\"type\":{}}}",
                quoted(&one.symbol),
                one.type_id.0
            )
        })
        .collect();
    let releases = match releases.is_empty() {
        true => String::new(),
        false => format!("\"releases\":[{}],", releases.join(",")),
    };
    let mut constants: Vec<&crate::interface::AbiConstant> =
        surface.interface.constants.iter().collect();
    constants.sort_by(|left, right| left.name.cmp(&right.name));
    let constants: Vec<String> = constants
        .into_iter()
        .map(|one| {
            format!(
                "{{\"name\":{},\"type\":{},\"value\":{}}}",
                quoted(&one.name),
                one.type_id.0,
                quoted(&one.value)
            )
        })
        .collect();
    let constants = match constants.is_empty() {
        true => String::new(),
        false => format!("\"constants\":[{}],", constants.join(",")),
    };

    format!(
        "{{\"abi\":{{\"major\":{},\"minor\":{}}},\"artifact\":{},{constants}{releases}\"routines\":[{routines}],\
         \"schema\":{},\"schema_version\":{MANIFEST_SCHEMA_VERSION},\"target\":{},\
         \"types\":[{types}]}}",
        surface.major,
        surface.minor,
        quoted(&surface.artifact),
        quoted(MANIFEST_SCHEMA),
        quoted(surface.interface.target.rust_target_triple()),
    )
}

/// How an artifact was built. Feeds `build_fingerprint` only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BuildProvenance {
    pub compiler: String,
    pub runtime: String,
    pub profile: String,
    /// Native inputs in link order. Order is significant.
    pub native_inputs: Vec<String>,
}

/// The complete manifest written as `<artifact>.folabi.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbiManifest {
    pub surface: ResolvedAbiSurface,
    pub provenance: BuildProvenance,
}

impl AbiManifest {
    /// The full canonical document.
    pub fn canonical_json(&self) -> String {
        let interface = canonical_interface_json(&self.surface);
        let inputs = self
            .provenance
            .native_inputs
            .iter()
            .map(|input| quoted(input))
            .collect::<Vec<_>>()
            .join(",");
        // The interface object is embedded verbatim so the bytes hashed by
        // `interface_fingerprint` appear unchanged inside the full document.
        format!(
            "{{\"build_fingerprint\":{},\"interface\":{interface},\
             \"interface_fingerprint\":{},\"provenance\":{{\"compiler\":{},\
             \"native_inputs\":[{inputs}],\"profile\":{},\"runtime\":{}}}}}",
            quoted(&self.build_fingerprint()),
            quoted(&self.interface_fingerprint()),
            quoted(&self.provenance.compiler),
            quoted(&self.provenance.profile),
            quoted(&self.provenance.runtime),
        )
    }

    /// Public target ABI facts only. Controls compatibility.
    pub fn interface_fingerprint(&self) -> String {
        digest(canonical_interface_json(&self.surface).as_bytes())
    }

    /// Toolchain, profile, and native inputs. Controls cache identity.
    pub fn build_fingerprint(&self) -> String {
        let mut rendered = String::new();
        rendered.push_str(&self.provenance.compiler);
        rendered.push('\n');
        rendered.push_str(&self.provenance.runtime);
        rendered.push('\n');
        rendered.push_str(&self.provenance.profile);
        rendered.push('\n');
        for input in &self.provenance.native_inputs {
            rendered.push_str(input);
            rendered.push('\n');
        }
        digest(rendered.as_bytes())
    }
}

/// FNV-1a, matching every other fingerprint in the tree. Stable across
/// platforms and Rust versions, which `std`'s hasher is not.
pub fn digest(bytes: &[u8]) -> String {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for byte in bytes {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    format!("{hash:016x}")
}

/// Build a type table's canonical rendering, for tests and diagnostics.
pub fn canonical_type_table_json(table: &AbiTypeTable) -> String {
    let rendered = table
        .iter()
        .map(|(id, ty)| render_type(id, ty))
        .collect::<Vec<_>>()
        .join(",");
    format!("[{rendered}]")
}

/// Why a written manifest could not be read back.
///
/// Reading is a separate concern from writing, and the errors say so: every
/// variant names the exact fact that did not survive, because a manifest is
/// evidence and "malformed" tells a reader nothing about what to fix.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestError {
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
    UnknownConvention {
        convention: String,
    },
    UnknownFacing {
        facing: String,
    },
    UnknownTagWidth {
        width: String,
    },
    UnsupportedTypeKind {
        kind: String,
    },
    TypeTableOutOfOrder {
        expected: usize,
        found: i64,
    },
    DanglingTypeId {
        symbol: String,
        id: i64,
    },
    /// The document's own recorded fingerprint disagrees with its body, which
    /// means it was hand-edited or truncated. Either way it is not evidence.
    FingerprintMismatch {
        field: &'static str,
        recorded: String,
        actual: String,
    },
}

impl From<JsonError> for ManifestError {
    fn from(error: JsonError) -> Self {
        Self::Json(error)
    }
}

impl std::fmt::Display for ManifestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Json(error) => write!(f, "the ABI manifest is not readable: {error}"),
            Self::UnknownSchema { found } => write!(
                f,
                "the ABI manifest declares schema '{found}'; this compiler reads '{MANIFEST_SCHEMA}'"
            ),
            Self::UnsupportedVersion { found } => write!(
                f,
                "the ABI manifest declares schema version {found}; this compiler reads \
                 {MANIFEST_SCHEMA_VERSION}"
            ),
            Self::UnknownTarget { triple } => {
                write!(f, "the ABI manifest names unknown target '{triple}'")
            }
            Self::UnknownScalar { name } => {
                write!(f, "the ABI manifest names unknown scalar '{name}'")
            }
            Self::UnknownConvention { convention } => write!(
                f,
                "the ABI manifest names calling convention '{convention}'"
            ),
            Self::UnknownFacing { facing } => {
                write!(f, "the ABI manifest names direction '{facing}'")
            }
            Self::UnknownTagWidth { width } => {
                write!(f, "the ABI manifest names entry tag width '{width}'")
            }
            Self::UnsupportedTypeKind { kind } => {
                write!(f, "the ABI manifest names type kind '{kind}'")
            }
            Self::TypeTableOutOfOrder { expected, found } => write!(
                f,
                "the ABI manifest's type table is out of order: position {expected} carries id \
                 {found}"
            ),
            Self::DanglingTypeId { symbol, id } => write!(
                f,
                "routine '{symbol}' references type id {id}, which the manifest's table does not \
                 define"
            ),
            Self::FingerprintMismatch {
                field,
                recorded,
                actual,
            } => write!(
                f,
                "the ABI manifest records {field} fingerprint {recorded} but its contents hash to \
                 {actual}; it was edited by hand or truncated"
            ),
        }
    }
}

impl std::error::Error for ManifestError {}

impl AbiManifest {
    /// Read a written manifest back.
    ///
    /// The inverse of `canonical_json`, and checked against it: both recorded
    /// fingerprints are recomputed from the reconstructed document and compared.
    /// That is what makes a checked-in manifest evidence rather than a note --
    /// `fol tool abi check` compares two of these, and comparing a hand-edited
    /// file would prove nothing.
    pub fn parse(text: &str) -> Result<Self, ManifestError> {
        let document = JsonValue::parse(text)?;
        let surface = read_surface(document.field("interface")?)?;
        let provenance_value = document.field("provenance")?;
        let provenance = BuildProvenance {
            compiler: provenance_value.string_field("compiler")?.to_string(),
            runtime: provenance_value.string_field("runtime")?.to_string(),
            profile: provenance_value.string_field("profile")?.to_string(),
            native_inputs: provenance_value
                .array_field("native_inputs")?
                .iter()
                .map(|item| {
                    item.as_str().map(str::to_string).ok_or(ManifestError::Json(
                        JsonError::WrongType {
                            field: "native_inputs".to_string(),
                            expected: "string",
                        },
                    ))
                })
                .collect::<Result<Vec<_>, _>>()?,
        };
        let manifest = Self {
            surface,
            provenance,
        };

        for (field, recorded) in [
            (
                "interface",
                document.string_field("interface_fingerprint")?.to_string(),
            ),
            (
                "build",
                document.string_field("build_fingerprint")?.to_string(),
            ),
        ] {
            let actual = match field {
                "interface" => manifest.interface_fingerprint(),
                _ => manifest.build_fingerprint(),
            };
            if recorded != actual {
                return Err(ManifestError::FingerprintMismatch {
                    field: match field {
                        "interface" => "interface",
                        _ => "build",
                    },
                    recorded,
                    actual,
                });
            }
        }
        Ok(manifest)
    }
}

fn read_surface(value: &JsonValue) -> Result<ResolvedAbiSurface, ManifestError> {
    let schema = value.string_field("schema")?;
    if schema != MANIFEST_SCHEMA {
        return Err(ManifestError::UnknownSchema {
            found: schema.to_string(),
        });
    }
    let version = value.integer_field("schema_version")?;
    if version != i64::from(MANIFEST_SCHEMA_VERSION) {
        return Err(ManifestError::UnsupportedVersion { found: version });
    }
    let triple = value.string_field("target")?;
    let target =
        fol_types::ResolvedTarget::resolve(triple).map_err(|_| ManifestError::UnknownTarget {
            triple: triple.to_string(),
        })?;

    // Written in id order and read back positionally: an id that does not match
    // its position means the document was reordered, which would silently
    // repoint every routine at a different type.
    let mut types = AbiTypeTable::new();
    for (position, entry) in value.array_field("types")?.iter().enumerate() {
        let id = entry.integer_field("id")?;
        let ty = read_type(entry)?;
        let interned = types.intern(ty);
        if id != interned.0 as i64 || position != interned.0 {
            return Err(ManifestError::TypeTableOutOfOrder {
                expected: position,
                found: id,
            });
        }
    }

    for (id, ty) in types.iter() {
        for referenced in ty.referenced_type_ids() {
            if types.get(referenced).is_none() {
                return Err(ManifestError::DanglingTypeId {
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

    let mut releases = Vec::new();
    if value.field("releases").is_ok() {
        for entry in value.array_field("releases")? {
            let symbol = entry.string_field("symbol")?.to_string();
            let type_id = read_referenced_type(entry.integer_field("type")?, &types, &symbol)?;
            releases.push(crate::interface::AbiRelease { symbol, type_id });
        }
    }
    let mut constants = Vec::new();
    if value.field("constants").is_ok() {
        for entry in value.array_field("constants")? {
            let name = entry.string_field("name")?.to_string();
            let type_id = read_referenced_type(entry.integer_field("type")?, &types, &name)?;
            let value = entry.string_field("value")?.to_string();
            constants.push(crate::interface::AbiConstant {
                name,
                type_id,
                value,
            });
        }
    }
    let abi = value.field("abi")?;
    let major = u32::try_from(abi.integer_field("major")?).map_err(|_| {
        ManifestError::Json(JsonError::WrongType {
            field: "major".to_string(),
            expected: "a non-negative 32-bit integer",
        })
    })?;
    let minor = u32::try_from(abi.integer_field("minor")?).map_err(|_| {
        ManifestError::Json(JsonError::WrongType {
            field: "minor".to_string(),
            expected: "a non-negative 32-bit integer",
        })
    })?;
    Ok(ResolvedAbiSurface {
        artifact: value.string_field("artifact")?.to_string(),
        major,
        minor,
        interface: crate::interface::ForeignInterface {
            target,
            types,
            routines,
            releases,
            constants,
        },
    })
}

fn read_mutability(entry: &JsonValue) -> Result<crate::types::AbiMutability, ManifestError> {
    crate::types::AbiMutability::from_keyword(entry.string_field("mutability")?).ok_or_else(|| {
        ManifestError::Json(JsonError::WrongType {
            field: "mutability".to_string(),
            expected: "\"const\" or \"mutable\"",
        })
    })
}

fn read_nullability(entry: &JsonValue) -> Result<crate::types::AbiNullability, ManifestError> {
    crate::types::AbiNullability::from_keyword(entry.string_field("nullability")?).ok_or_else(
        || {
            ManifestError::Json(JsonError::WrongType {
                field: "nullability".to_string(),
                expected: "\"non-null\" or \"nullable\"",
            })
        },
    )
}

fn read_ownership(entry: &JsonValue) -> Result<crate::types::AbiOwnership, ManifestError> {
    crate::types::AbiOwnership::from_keyword(entry.string_field("ownership")?).ok_or_else(|| {
        ManifestError::Json(JsonError::WrongType {
            field: "ownership".to_string(),
            expected: "\"borrowed\" or \"transferred\"",
        })
    })
}

fn read_escape(entry: &JsonValue) -> Result<crate::types::AbiEscape, ManifestError> {
    crate::types::AbiEscape::from_keyword(entry.string_field("escape")?).ok_or_else(|| {
        ManifestError::Json(JsonError::WrongType {
            field: "escape".to_string(),
            expected: "\"call-scoped\" or \"retained\"",
        })
    })
}

fn read_optional_string(entry: &JsonValue, field: &str) -> Result<Option<String>, ManifestError> {
    match entry.field(field)? {
        JsonValue::Null => Ok(None),
        JsonValue::String(text) => Ok(Some(text.clone())),
        _ => Err(ManifestError::Json(JsonError::WrongType {
            field: field.to_string(),
            expected: "a string or null",
        })),
    }
}

fn read_type(entry: &JsonValue) -> Result<AbiType, ManifestError> {
    let kind = entry.string_field("kind")?;
    Ok(match kind {
        "void" => AbiType::Void,
        "scalar" => {
            let name = entry.string_field("scalar")?;
            AbiType::Scalar(export_scalar_for_name(name).ok_or_else(|| {
                ManifestError::UnknownScalar {
                    name: name.to_string(),
                }
            })?)
        }
        "borrowed-string" => AbiType::BorrowedString,
        "opaque-handle" => AbiType::OpaqueHandle {
            name: entry.string_field("name")?.to_string(),
        },
        "pointer" => AbiType::Pointer {
            target: read_type_index(entry.integer_field("target")?)?,
            mutability: read_mutability(entry)?,
            nullability: read_nullability(entry)?,
            ownership: read_ownership(entry)?,
            escape: read_escape(entry)?,
            destructor: read_optional_string(entry, "destructor")?,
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
            element: read_type_index(entry.integer_field("element")?)?,
            mutability: read_mutability(entry)?,
        },
        "offset-pointer" => AbiType::OffsetPointer,
        "copied-slice" => AbiType::CopiedSlice {
            element: read_type_index(entry.integer_field("element")?)?,
        },
        "copied-string" => AbiType::CopiedString,
        "copied-string-list" => AbiType::CopiedStringList,
        "array" => AbiType::Array {
            element: read_type_index(entry.integer_field("element")?)?,
            len: u64::try_from(entry.integer_field("len")?).map_err(|_| {
                ManifestError::Json(JsonError::WrongType {
                    field: "len".to_string(),
                    expected: "an element count",
                })
            })?,
        },
        "owned-string" => AbiType::OwnedString,
        "optional" => AbiType::Optional {
            value: read_type_index(entry.integer_field("value")?)?,
        },
        "owned-slice" => AbiType::OwnedSlice {
            element: read_type_index(entry.integer_field("element")?)?,
        },
        "borrowed-slice" => AbiType::BorrowedSlice {
            element: read_type_index(entry.integer_field("element")?)?,
            mutability: read_mutability(entry)?,
        },
        "record" => {
            let mut fields = Vec::new();
            for field in entry.array_field("fields")? {
                fields.push(crate::types::AbiField {
                    name: field.string_field("name")?.to_string(),
                    type_id: read_type_index(field.integer_field("type")?)?,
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
                            ManifestError::Json(JsonError::WrongType {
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
        "entry" => {
            let mut variants = Vec::new();
            for variant in entry.array_field("variants")? {
                variants.push(crate::types::AbiVariant {
                    name: variant.string_field("name")?.to_string(),
                    discriminant: variant.integer_field("discriminant")?,
                    payload: match variant.field("payload")? {
                        JsonValue::Null => None,
                        JsonValue::Integer(raw) => Some(read_type_index(*raw)?),
                        _ => {
                            return Err(ManifestError::Json(JsonError::WrongType {
                                field: "payload".to_string(),
                                expected: "a type index or null",
                            }))
                        }
                    },
                });
            }
            let width = entry.string_field("tag")?;
            AbiType::Entry {
                name: entry.string_field("name")?.to_string(),
                tag: int_width_for_name(width).ok_or_else(|| ManifestError::UnknownTagWidth {
                    width: width.to_string(),
                })?,
                variants,
            }
        }
        "callback" => {
            let mut parameters = Vec::new();
            for parameter in entry.array_field("parameters")? {
                let raw = parameter.as_i64().ok_or_else(|| {
                    ManifestError::Json(JsonError::WrongType {
                        field: "parameters".to_string(),
                        expected: "a type index",
                    })
                })?;
                parameters.push(read_type_index(raw)?);
            }
            AbiType::Callback {
                parameters,
                result: read_type_index(entry.integer_field("result")?)?,
                context: match entry.string_field("context")? {
                    "first" => crate::CallbackContextSlot::First,
                    "last" => crate::CallbackContextSlot::Last,
                    "absent" => crate::CallbackContextSlot::Absent,
                    other => {
                        return Err(ManifestError::UnsupportedTypeKind {
                            kind: format!("callback with context '{other}'"),
                        })
                    }
                },
                keeper_record: read_optional_string(entry, "keeper_record")?,
            }
        }
        other => {
            return Err(ManifestError::UnsupportedTypeKind {
                kind: other.to_string(),
            })
        }
    })
}

fn read_routine(entry: &JsonValue, types: &AbiTypeTable) -> Result<ForeignRoutine, ManifestError> {
    let symbol = entry.string_field("symbol")?.to_string();
    let mut parameters = Vec::new();
    for parameter in entry.array_field("parameters")? {
        parameters.push(crate::interface::AbiParameter {
            name: parameter.string_field("name")?.to_string(),
            type_id: read_referenced_type(parameter.integer_field("type")?, types, &symbol)?,
            direction: match parameter.string_field("direction")? {
                "in" => crate::interface::AbiDirection::In,
                "out" => crate::interface::AbiDirection::Out,
                "inout" => crate::interface::AbiDirection::InOut,
                "take" => crate::interface::AbiDirection::Take,
                _ => {
                    return Err(ManifestError::Json(JsonError::WrongType {
                        field: "direction".to_string(),
                        expected: "\"in\", \"out\", \"inout\", or \"take\"",
                    }))
                }
            },
        });
    }
    let facing = entry.string_field("facing")?;
    // The domain and role, when the routine names one. Absent for every
    // routine that does not touch a handle, which is most of them.
    let handle = match entry.field("handle") {
        Ok(JsonValue::Null) | Err(_) => None,
        Ok(value) => Some(crate::annotation::HandleUse {
            domain: value.string_field("domain")?.to_string(),
            role: crate::annotation::HandleRole::from_keyword(value.string_field("role")?)
                .ok_or_else(|| ManifestError::UnknownConvention {
                    convention: value.string_field("role").unwrap_or_default().to_string(),
                })?,
        }),
    };
    Ok(ForeignRoutine {
        handle,
        fol_path: entry.string_field("fol_path")?.to_string(),
        convention: match entry.string_field("convention")? {
            "C" => crate::interface::AbiCallingConvention::C,
            other => {
                return Err(ManifestError::UnknownConvention {
                    convention: other.to_string(),
                })
            }
        },
        facing: match facing {
            "export" => AbiFacing::Export,
            "import" => AbiFacing::Import,
            other => {
                return Err(ManifestError::UnknownFacing {
                    facing: other.to_string(),
                })
            }
        },
        result: read_referenced_type(entry.integer_field("result")?, types, &symbol)?,
        result_place: match entry.string_field("result_place") {
            Ok(place) => AbiResultPlace::from_keyword(place).ok_or_else(|| {
                ManifestError::UnknownConvention {
                    convention: place.to_string(),
                }
            })?,
            Err(_) => AbiResultPlace::OutPointer,
        },
        error: match entry.field("error")? {
            JsonValue::Null => AbiErrorContract::Infallible,
            JsonValue::Integer(raw) => AbiErrorContract::Recoverable {
                error_type: read_referenced_type(*raw, types, &symbol)?,
            },
            _ => {
                return Err(ManifestError::Json(JsonError::WrongType {
                    field: "error".to_string(),
                    expected: "a type index or null",
                }))
            }
        },
        // Neither selection nor effects nor origin is an ABI fact, so the
        // manifest does not carry them and a read-back surface uses the
        // defaults. `compare_surfaces` reads none of the three.
        selection: crate::interface::ExportSelection {
            package_visible: true,
            abi_selected: true,
        },
        effects: crate::interface::AbiEffects::default(),
        origin: crate::interface::AbiSourceOrigin::default(),
        parameters,
        symbol,
    })
}

fn read_type_index(raw: i64) -> Result<AbiTypeId, ManifestError> {
    usize::try_from(raw).map(AbiTypeId).map_err(|_| {
        ManifestError::Json(JsonError::WrongType {
            field: "type".to_string(),
            expected: "a type index",
        })
    })
}

fn read_referenced_type(
    raw: i64,
    types: &AbiTypeTable,
    symbol: &str,
) -> Result<AbiTypeId, ManifestError> {
    usize::try_from(raw)
        .ok()
        .filter(|index| *index < types.len())
        .map(AbiTypeId)
        .ok_or(ManifestError::DanglingTypeId {
            symbol: symbol.to_string(),
            id: raw,
        })
}

/// The export manifest's own scalar spellings.
///
/// Deliberately not shared with the import manifest's reader: that one writes
/// `bool`/`char` and this one writes FOL's `bol`/`chr`, and a shared mapper
/// accepting both would let a document mix the two.
fn export_scalar_for_name(name: &str) -> Option<AbiScalar> {
    Some(match name {
        "bol" => AbiScalar::Bool,
        "chr" => AbiScalar::Char,
        "f32" => AbiScalar::Float(fol_types::FloatWidth::F32),
        "f64" => AbiScalar::Float(fol_types::FloatWidth::F64),
        other => AbiScalar::Int(int_width_for_name(other)?),
    })
}

fn int_width_for_name(name: &str) -> Option<fol_types::IntWidth> {
    Some(match name {
        "i8" => fol_types::IntWidth::I8,
        "i16" => fol_types::IntWidth::I16,
        "i32" => fol_types::IntWidth::I32,
        "i64" => fol_types::IntWidth::I64,
        "u8" => fol_types::IntWidth::U8,
        "u16" => fol_types::IntWidth::U16,
        "u32" => fol_types::IntWidth::U32,
        "u64" => fol_types::IntWidth::U64,
        _ => return None,
    })
}

/// How two interfaces relate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AbiCompatibility {
    /// Byte-identical public facts.
    Identical,
    /// Only disjoint additions; existing symbols unchanged.
    MinorCompatible,
    /// A public symbol, type, layout, ownership, or error rule changed.
    Breaking,
    /// The two surfaces describe different targets, so no comparison of their
    /// layouts means anything. Distinct from `Breaking` because nothing about
    /// the source changed -- the baseline is simply not evidence for this
    /// target.
    TargetMismatch,
}

/// Compare a candidate surface against a baseline.
///
/// Adding a disjoint symbol is minor-compatible; changing or removing one is
/// breaking. Section 4.11 requires a checked-in baseline comparison to fail a
/// breaking change unless the ABI major is explicitly incremented.
pub fn compare_surfaces(
    baseline: &ResolvedAbiSurface,
    candidate: &ResolvedAbiSurface,
) -> AbiCompatibility {
    if canonical_interface_json(baseline) == canonical_interface_json(candidate) {
        return AbiCompatibility::Identical;
    }
    // Cross-target manifests are never comparable as if layout-compatible, and
    // this is not a break: nothing about the source changed, the baseline is
    // simply not evidence for this target. Reporting it as breaking would send
    // a reader looking for a change that is not there.
    if baseline.interface.target != candidate.interface.target {
        return AbiCompatibility::TargetMismatch;
    }
    for existing in &baseline.interface.routines {
        let Some(updated) = candidate
            .interface
            .routines
            .iter()
            .find(|routine| routine.symbol == existing.symbol)
        else {
            return AbiCompatibility::Breaking;
        };
        if render_routine_with_types(existing, &baseline.interface.types)
            != render_routine_with_types(updated, &candidate.interface.types)
        {
            return AbiCompatibility::Breaking;
        }
    }
    for existing in &baseline.interface.releases {
        let mut now = candidate.interface.releases.iter();
        let kept = now
            .find(|one| one.symbol == existing.symbol)
            .is_some_and(|one| {
                expand_type(one.type_id, &candidate.interface.types)
                    == expand_type(existing.type_id, &baseline.interface.types)
            });
        if !kept {
            return AbiCompatibility::Breaking;
        }
    }
    // A new value is a minor change, as a version number has one each time.
    for existing in &baseline.interface.constants {
        let mut now = candidate.interface.constants.iter();
        let kept = now
            .find(|one| one.name == existing.name)
            .is_some_and(|one| {
                expand_type(one.type_id, &candidate.interface.types)
                    == expand_type(existing.type_id, &baseline.interface.types)
            });
        if !kept {
            return AbiCompatibility::Breaking;
        }
    }
    AbiCompatibility::MinorCompatible
}

/// A routine rendered with its parameter types expanded.
///
/// Comparing type *ids* would be wrong: an id is a position in a table, and
/// inserting an unrelated type renumbers it without changing any ABI fact.
fn render_routine_with_types(routine: &ForeignRoutine, table: &AbiTypeTable) -> String {
    let mut rendered = String::new();
    rendered.push_str(&routine.symbol);
    rendered.push('|');
    rendered.push_str(routine.convention.as_str());
    rendered.push('|');
    for parameter in &routine.parameters {
        rendered.push_str(parameter.direction.as_str());
        rendered.push(':');
        rendered.push_str(&expand_type(parameter.type_id, table));
        rendered.push(',');
    }
    rendered.push('|');
    rendered.push_str(&expand_type(routine.result, table));
    rendered.push('@');
    rendered.push_str(routine.result_place.as_str());
    rendered.push('|');
    match &routine.error {
        AbiErrorContract::Infallible => rendered.push_str("infallible"),
        AbiErrorContract::Recoverable { error_type } => {
            rendered.push_str(&expand_type(*error_type, table));
        }
    }
    rendered
}

/// A type rendered structurally, independent of its id.
fn expand_type(id: AbiTypeId, table: &AbiTypeTable) -> String {
    let mut visiting = std::collections::BTreeSet::new();
    expand_type_inner(id, table, &mut visiting)
}

fn expand_type_inner(
    id: AbiTypeId,
    table: &AbiTypeTable,
    visiting: &mut std::collections::BTreeSet<AbiTypeId>,
) -> String {
    if !visiting.insert(id) {
        return format!("cycle({})", id.0);
    }
    let Some(ty) = table.get(id) else {
        visiting.remove(&id);
        return "?".to_string();
    };
    let rendered = match ty {
        AbiType::Scalar(scalar) => scalar.c_type(),
        AbiType::Void => "void".to_string(),
        AbiType::Pointer {
            target,
            mutability,
            nullability,
            ownership,
            escape,
            destructor,
        } => format!(
            "ptr({},{mutability:?},{nullability:?},{ownership:?},{escape:?},{})",
            expand_type_inner(*target, table, visiting),
            destructor.as_deref().unwrap_or("-")
        ),
        AbiType::Record {
            name,
            fields,
            align,
        } => {
            let align_suffix = align
                .map(|bytes| format!("@align({bytes})"))
                .unwrap_or_default();
            format!(
                "record {name}{align_suffix}({})",
                fields
                    .iter()
                    .map(|field| format!(
                        "{}:{}",
                        field.name,
                        expand_type_inner(field.type_id, table, visiting)
                    ))
                    .collect::<Vec<_>>()
                    .join(",")
            )
        }
        AbiType::Entry {
            name,
            tag,
            variants,
        } => format!(
            "entry {name}<{}>({})",
            tag.as_str(),
            variants
                .iter()
                .map(|variant| format!(
                    "{}={}:{}",
                    variant.name,
                    variant.discriminant,
                    variant
                        .payload
                        .map(|id| expand_type_inner(id, table, visiting))
                        .unwrap_or_else(|| "-".to_string())
                ))
                .collect::<Vec<_>>()
                .join(",")
        ),
        AbiType::BorrowedString => "str".to_string(),
        AbiType::OwnedString => "owned str".to_string(),
        AbiType::Optional { value } => {
            format!("optional({})", expand_type_inner(*value, table, visiting))
        }
        AbiType::OwnedSlice { element } => {
            format!("owned({})", expand_type_inner(*element, table, visiting))
        }
        AbiType::BorrowedSlice {
            element,
            mutability,
        } => {
            format!(
                "slice({},{mutability:?})",
                expand_type_inner(*element, table, visiting)
            )
        }
        AbiType::CString { mutability } => format!("cstring({mutability:?})"),
        AbiType::CStringList { counted } => format!("cstring_list({counted})"),
        AbiType::RawBytes { mutability } => format!("raw_bytes({mutability:?})"),
        AbiType::RawSlice {
            element,
            mutability,
        } => format!(
            "raw_slice({},{mutability:?})",
            expand_type_inner(*element, table, visiting)
        ),
        AbiType::OffsetPointer => "offset_ptr".to_string(),
        AbiType::CopiedSlice { element } => {
            format!(
                "copied_slice({})",
                expand_type_inner(*element, table, visiting)
            )
        }
        AbiType::CopiedString => "copied cstring".to_string(),
        AbiType::CopiedStringList => "copied cstring list".to_string(),
        AbiType::Array { element, len } => {
            format!("{}[{len}]", expand_type_inner(*element, table, visiting))
        }
        AbiType::OpaqueHandle { name } => format!("handle {name}"),
        AbiType::Callback {
            parameters, result, ..
        } => format!(
            "callback({}) -> {}",
            parameters
                .iter()
                .map(|id| expand_type_inner(*id, table, visiting))
                .collect::<Vec<_>>()
                .join(","),
            expand_type_inner(*result, table, visiting)
        ),
    };
    visiting.remove(&id);
    rendered
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::interface::{
        AbiCallingConvention, AbiDirection, AbiEffects, AbiErrorContract, AbiFacing, AbiParameter,
        AbiSourceOrigin, ExportSelection, ForeignInterface, ForeignRoutine,
    };
    use crate::types::{AbiEscape, AbiField, AbiMutability, AbiNullability, AbiOwnership};

    fn sample_manifest() -> AbiManifest {
        let mut types = AbiTypeTable::new();
        let u64_id = types.intern_int(fol_types::IntWidth::U64);
        let rec_id = types.intern(AbiType::Record {
            name: "AlignedState".to_string(),
            fields: vec![AbiField {
                name: "word".to_string(),
                type_id: u64_id,
            }],
            align: Some(64),
        });
        let ptr_id = types.intern(AbiType::Pointer {
            target: rec_id,
            mutability: AbiMutability::Const,
            nullability: AbiNullability::NonNull,
            ownership: AbiOwnership::Borrowed,
            escape: AbiEscape::CallScoped,
            destructor: None,
        });
        let list_id = types.intern(AbiType::CStringList { counted: true });
        let void_id = types.intern(AbiType::Void);
        let surface = ResolvedAbiSurface {
            artifact: "demo".to_string(),
            major: 1,
            minor: 2,
            interface: ForeignInterface {
                releases: Vec::new(),
                constants: Vec::new(),
                target: fol_types::ResolvedTarget::resolve("x86_64-linux-gnu").expect("target"),
                types,
                routines: vec![ForeignRoutine {
                    fol_path: "demo::run".to_string(),
                    symbol: "demo_run".to_string(),
                    convention: AbiCallingConvention::C,
                    facing: AbiFacing::Export,
                    parameters: vec![
                        AbiParameter {
                            name: "state".to_string(),
                            type_id: ptr_id,
                            direction: AbiDirection::In,
                        },
                        AbiParameter {
                            name: "args".to_string(),
                            type_id: list_id,
                            direction: AbiDirection::In,
                        },
                    ],
                    result: void_id,
                    result_place: AbiResultPlace::OutPointer,
                    error: AbiErrorContract::Infallible,
                    handle: None,
                    selection: ExportSelection {
                        package_visible: true,
                        abi_selected: true,
                    },
                    effects: AbiEffects::default(),
                    origin: AbiSourceOrigin::default(),
                }],
            },
        };
        AbiManifest {
            surface,
            provenance: BuildProvenance {
                compiler: "0.6.1".to_string(),
                runtime: "fol-runtime".to_string(),
                profile: "debug".to_string(),
                native_inputs: Vec::new(),
            },
        }
    }

    #[test]
    fn record_align_round_trips_and_enum_casing_is_lowercase() {
        let manifest = sample_manifest();
        let json = manifest.canonical_json();
        assert!(json.contains("\"align\":64"));
        assert!(json.contains("\"mutability\":\"const\""));
        assert!(json.contains("\"nullability\":\"non-null\""));
        assert!(json.contains("\"ownership\":\"borrowed\""));
        assert!(json.contains("\"escape\":\"call-scoped\""));

        let parsed = AbiManifest::parse(&json).expect("round-trip parse");
        assert_eq!(parsed, manifest);
    }

    #[test]
    fn rejects_bogus_enums_negative_versions_non_booleans_and_bad_align() {
        let json = sample_manifest().canonical_json();
        for (old, new) in [
            ("\"mutability\":\"const\"", "\"mutability\":\"bogus\""),
            ("\"mutability\":\"const\"", "\"mutability\":\"Const\""),
            ("\"direction\":\"in\"", "\"direction\":\"sideways\""),
            ("\"major\":1", "\"major\":-1"),
            ("\"minor\":2", "\"minor\":-5"),
            ("\"counted\":true", "\"counted\":\"yes\""),
            ("\"destructor\":null", "\"destructor\":123"),
            ("\"align\":64", "\"align\":3"),
            ("\"target\":1", "\"target\":999"),
        ] {
            let mutated = json.replacen(old, new, 1);
            assert_ne!(mutated, json, "expected mutation for {old} -> {new}");
            let err =
                AbiManifest::parse(&mutated).expect_err(&format!("manifest should reject {new}"));
            assert!(
                !matches!(err, ManifestError::FingerprintMismatch { .. }),
                "expected validation error for {new}, got {err:?}"
            );
        }
    }

    #[test]
    fn rejects_non_c_abi_integer_widths_in_scalars_and_entry_tags() {
        let json = sample_manifest().canonical_json();
        for bad in ["arch", "uarch", "i128", "u128"] {
            let mutated = json.replacen("\"scalar\":\"u64\"", &format!("\"scalar\":\"{bad}\""), 1);
            assert_ne!(mutated, json);
            let err = AbiManifest::parse(&mutated)
                .expect_err(&format!("scalar width '{bad}' must be rejected"));
            assert!(
                matches!(err, ManifestError::UnknownScalar { ref name } if name == bad),
                "expected UnknownScalar for {bad}, got {err:?}"
            );
        }

        let mut manifest = sample_manifest();
        let entry_id = manifest.surface.interface.types.intern(AbiType::Entry {
            name: "Mode".to_string(),
            tag: fol_types::IntWidth::I32,
            variants: vec![crate::types::AbiVariant {
                name: "Ready".to_string(),
                discriminant: 0,
                payload: None,
            }],
        });
        manifest.surface.interface.routines[0].result = entry_id;
        let entry_json = manifest.canonical_json();
        for bad in ["arch", "uarch", "i128", "u128"] {
            let mutated = entry_json.replacen("\"tag\":\"i32\"", &format!("\"tag\":\"{bad}\""), 1);
            assert_ne!(mutated, entry_json);
            let err = AbiManifest::parse(&mutated)
                .expect_err(&format!("entry tag width '{bad}' must be rejected"));
            assert!(
                matches!(err, ManifestError::UnknownTagWidth { ref width } if width == bad),
                "expected UnknownTagWidth for {bad}, got {err:?}"
            );
        }
    }
}
