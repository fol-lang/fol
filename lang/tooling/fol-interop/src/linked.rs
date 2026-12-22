//! Projects one analyzed import into the shape native code generation consumes.

use crate::interface::HandlePointees;
use fol_abi::{ImportedInterface, LinkedImport, MeasuredField, MeasuredRecord};
use gerc::{GenerationBundle, RustItem, RustLinkAtom};
use std::collections::BTreeMap;

/// Collects the measured layouts and exact link inputs behind `interface`.
pub(crate) fn link_import(
    interface: ImportedInterface,
    pointees: HandlePointees,
    bundle: &GenerationBundle,
    dynamic_soname: Option<String>,
) -> LinkedImport {
    let link_inputs = if dynamic_soname.is_some() {
        Vec::new()
    } else {
        artifact_paths(bundle)
    };
    LinkedImport {
        interface,
        records: measured_records(bundle),
        pointees,
        dynamic_soname,
        link_inputs,
    }
}

/// The provider and its resolved dependencies, in link order.
pub(crate) fn artifact_paths(bundle: &GenerationBundle) -> Vec<std::path::PathBuf> {
    bundle
        .link_plan()
        .atoms()
        .iter()
        .filter_map(|atom| match atom {
            RustLinkAtom::Artifact(artifact) => Some(artifact.canonical_path().to_path_buf()),
            _ => None,
        })
        .collect()
}

/// Every complete record the bundle projects, converted from bits to bytes.
fn measured_records(bundle: &GenerationBundle) -> BTreeMap<String, MeasuredRecord> {
    bundle
        .projection()
        .items()
        .iter()
        .filter_map(|item| match item {
            RustItem::Record(record) => Some(record),
            _ => None,
        })
        .filter_map(|record| {
            let size = record.size_bits()? / 8;
            let align = u64::from(record.alignment_bits()?) / 8;
            let fields = record
                .fields()
                .iter()
                .map(|field| MeasuredField {
                    name: field.rust_name().as_str().to_string(),
                    offset: field.offset_bits() / 8,
                    size: field.size_bits() / 8,
                })
                .collect();
            Some((
                record.rust_name().as_str().to_string(),
                MeasuredRecord {
                    size,
                    align,
                    fields,
                },
            ))
        })
        .collect()
}
