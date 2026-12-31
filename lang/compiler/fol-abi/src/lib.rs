//! The canonical FOL C ABI model.
//!
//! Dependency-foundation crate: `fol-types` is its only dependency, because
//! both the compiler and the interop stack consume this schema and anything it
//! pulled in would become a dependency of both. Enforced by
//! `crate_graph_tests`.

pub mod annotation;
pub mod compat;
pub mod declare;
pub mod import;
pub mod import_manifest;
pub mod interface;
pub mod json;
pub mod layout;
pub mod linked_import;
pub mod manifest;
pub mod metadata;
pub mod sha256;
pub mod types;
pub mod verify;

pub use annotation::{
    is_c_identifier, AnnotationError, AnnotationOverlay, AnnotationOverlayBuilder, BufferDomain,
    BufferRole, BufferUse, CallbackContext, CallbackUse, HandleDomain, HandleDomainSpec,
    HandleRole, HandleUse, ImportEffects, ImportErrorConvention, OwnedBufferUse, PointerContract,
    RoutineAnnotation, RoutineSpec, StringListUse, Upcast, WrittenBuffer, WrittenLengthIn,
};
pub use compat::{
    classify_duplicate_symbols, classify_external_symbol, is_reserved_c_identifier,
    AbiClassification, AbiRejection,
};
pub use declare::{
    BufferMode, ConstantDeclaration, ExportHandle, ExportRequest, ExportStyle, HandleDeclaration,
    ModuleDeclaration, SurfaceDeclaration,
};
pub use import::{
    scalar_for_measured_float, scalar_for_measured_integer, verify_effects, verify_status_mapping,
    CallbackTable, CallbackTableField, CapabilityModel, FieldRead, FieldReadKind, ImportRejection,
    ImportedConstant, ImportedInterface, ImportedRoutine,
};
pub use import_manifest::{
    canonical_import_interface_json, import_manifest_path, ImportInclude, ImportManifest,
    ImportManifestError, ImportProvenance, ProviderDependency, StaleImportInput,
    IMPORT_MANIFEST_SCHEMA, IMPORT_MANIFEST_SCHEMA_VERSION,
};
pub use interface::{
    AbiCallingConvention, AbiConstant, AbiDirection, AbiEffects, AbiErrorContract, AbiFacing,
    AbiParameter, AbiRelease, AbiResultPlace, AbiSourceOrigin, ExportSelection, ForeignInterface,
    ForeignInterfaceTemplate, ForeignRoutine, ResolvedAbiSurface,
};
pub use json::{JsonError, JsonValue};
pub use layout::{record_layout, size_and_align, FieldPlacement, LayoutError, RecordLayout};
pub use linked_import::{
    LinkedImport, LinkedImportSet, MeasuredField, MeasuredRecord, DYNAMIC_AVAILABLE_SYMBOL,
    DYNAMIC_ERROR_SYMBOL, DYNAMIC_LOAD_SYMBOL,
};
pub use manifest::{
    canonical_interface_json, canonical_type_table_json, compare_surfaces, digest,
    AbiCompatibility, AbiManifest, BuildProvenance, ManifestError, MANIFEST_SCHEMA,
    MANIFEST_SCHEMA_VERSION,
};
pub use metadata::{
    aggregate_matrix, c_projection_for, full_matrix, scalar_matrix, AbiTypeMatrixRow, STATUS_VALUES,
};
pub use sha256::{format_sha256_hex, sha256, sha256_file, sha256_file_hex, sha256_hex, Sha256};
pub use types::{
    AbiEscape, AbiField, AbiMutability, AbiNullability, AbiOwnership, AbiScalar, AbiType,
    AbiTypeId, AbiTypeTable, AbiVariant, CallbackContextSlot, OPAQUE_FIELD_PREFIX,
};
pub use verify::{verify_export_set, verify_type, verify_type_at, AbiPosition, CandidateType};
