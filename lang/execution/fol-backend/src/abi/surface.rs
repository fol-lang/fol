//! Resolving a build artifact's export allowlist into a `ResolvedAbiSurface`.
//!
//! The allowlist names FOL routines by path; this finds each one in the lowered
//! workspace, projects its signature, and produces the surface the header, the
//! manifest, and the wrappers are all generated from. Generating any of the
//! three from a different source is how a header and a library come to disagree.

use crate::session::BackendSession;
use crate::{BackendError, BackendErrorKind, BackendResult};
use fol_abi::ResolvedAbiSurface;
use fol_lower::abi::AbiExportRequest;

/// A routine's parameters, result, and error type, as lowering knows them.
type LoweredSignature = (
    Vec<(String, fol_lower::LoweredTypeId)>,
    Option<fol_lower::LoweredTypeId>,
    Option<fol_lower::LoweredTypeId>,
);

/// The namespace of a source unit inside its package, as part of a C name.
fn namespace_name(package: &fol_lower::LoweredPackage, unit: fol_resolver::SourceUnitId) -> String {
    let namespace = package
        .source_units
        .iter()
        .find(|source| source.source_unit_id == unit)
        .map_or("", |source| source.namespace.as_str());
    let mut segments: Vec<&str> = namespace
        .split("::")
        .filter(|segment| !segment.is_empty())
        .collect();
    if segments.first() == Some(&package.identity.display_name.as_str()) {
        segments.remove(0);
    }
    if segments.is_empty() {
        "root".to_string()
    } else {
        c_name_part(&segments.join("_"))
    }
}

/// Replaces what a C identifier cannot contain.
fn c_name_part(raw: &str) -> String {
    raw.replace(|ch: char| !ch.is_ascii_alphanumeric(), "_")
}

pub(crate) fn find_exported_routine_in_workspace<'a>(
    workspace: &'a fol_lower::LoweredWorkspace,
    path: &str,
) -> Option<(&'a fol_lower::LoweredPackage, &'a fol_lower::LoweredRoutine)> {
    if path.contains("::") {
        let mut qualified_found = None;
        for package in workspace.packages() {
            let pkg_prefix = format!("{}::", package.identity.display_name);
            for routine in package.routine_decls.values() {
                let Some(source_unit_id) = routine.source_unit_id else {
                    continue;
                };
                let Some(unit) = package
                    .source_units
                    .iter()
                    .find(|unit| unit.source_unit_id == source_unit_id)
                else {
                    continue;
                };
                let full_path = format!("{}::{}", unit.namespace, routine.name);
                let relative_path = unit
                    .namespace
                    .strip_prefix(&pkg_prefix)
                    .map(|ns| format!("{ns}::{}", routine.name));
                let matches_qualified = path == full_path || relative_path.as_deref() == Some(path);
                if matches_qualified {
                    if qualified_found.is_some() {
                        return None;
                    }
                    qualified_found = Some((package, routine));
                }
            }
        }
        if qualified_found.is_some() {
            return qualified_found;
        }
    }

    let wanted = path.rsplit("::").next().unwrap_or(path);
    let mut found = None;
    for package in workspace.packages() {
        for routine in package.routine_decls.values() {
            if routine.name != wanted {
                continue;
            }
            if found.is_some() {
                return None;
            }
            found = Some((package, routine));
        }
    }
    found
}

fn find_exported_routine<'a>(
    session: &'a BackendSession,
    path: &str,
) -> Option<(&'a fol_lower::LoweredPackage, &'a fol_lower::LoweredRoutine)> {
    find_exported_routine_in_workspace(session.workspace(), path)
}

fn resolve_signature(session: &BackendSession, path: &str) -> Option<LoweredSignature> {
    let table = session.workspace().type_table();
    let (_, routine) = find_exported_routine(session, path)?;
    let signature = routine.signature?;
    let Some(fol_lower::types::LoweredType::Routine(signature)) = table.get(signature) else {
        return None;
    };
    let params = routine
        .receiver_type
        .into_iter()
        .chain(signature.params.iter().copied())
        .enumerate()
        .map(|(index, id)| (format!("arg{index}"), id))
        .collect();
    Some((params, signature.return_type, signature.error_type))
}

fn abi_aggregate_names(
    session: &BackendSession,
) -> std::collections::BTreeMap<(fol_resolver::PackageIdentity, fol_lower::LoweredTypeId), String> {
    let mut short_counts: std::collections::BTreeMap<&str, usize> =
        std::collections::BTreeMap::new();
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            if matches!(
                declaration.kind,
                fol_lower::LoweredTypeDeclKind::Record { .. }
                    | fol_lower::LoweredTypeDeclKind::Entry { .. }
            ) {
                *short_counts.entry(declaration.name.as_str()).or_insert(0) += 1;
            }
        }
    }

    let mut names = std::collections::BTreeMap::new();
    let mut ns_counts: std::collections::BTreeMap<String, usize> =
        std::collections::BTreeMap::new();
    let mut preliminary = Vec::new();
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            if !matches!(
                declaration.kind,
                fol_lower::LoweredTypeDeclKind::Record { .. }
                    | fol_lower::LoweredTypeDeclKind::Entry { .. }
            ) {
                continue;
            }
            let base_name = if short_counts
                .get(declaration.name.as_str())
                .copied()
                .unwrap_or(0)
                <= 1
            {
                declaration.name.clone()
            } else {
                let namespace = namespace_name(package, declaration.source_unit_id);
                format!("{namespace}_{}", declaration.name)
            };
            *ns_counts.entry(base_name.clone()).or_insert(0) += 1;
            preliminary.push((package, declaration, base_name));
        }
    }
    for (package, declaration, base_name) in preliminary {
        let final_name = if ns_counts.get(&base_name).copied().unwrap_or(0) <= 1 {
            base_name
        } else {
            format!(
                "{}_{base_name}",
                c_name_part(&package.identity.display_name)
            )
        };
        names.insert(
            (package.identity.clone(), declaration.runtime_type),
            final_name,
        );
    }
    names
}

fn record_declarations(session: &BackendSession) -> fol_lower::abi::AbiRecordMap {
    let abi_names = abi_aggregate_names(session);
    let mut records = fol_lower::abi::AbiRecordMap::new();
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            let abi_name = abi_names
                .get(&(package.identity.clone(), declaration.runtime_type))
                .cloned()
                .unwrap_or_else(|| declaration.name.clone());
            let projected = match &declaration.kind {
                fol_lower::LoweredTypeDeclKind::Record { fields } => {
                    fol_lower::abi::AbiAggregateDecl::Record {
                        name: abi_name,
                        fields: fields
                            .iter()
                            .map(|field| (field.name.clone(), field.type_id))
                            .collect(),
                    }
                }
                fol_lower::LoweredTypeDeclKind::Entry { variants } => {
                    let mut ordered: Vec<_> = variants
                        .iter()
                        .enumerate()
                        .map(|(index, variant)| {
                            (
                                variant.explicit.then_some(variant.discriminant),
                                index,
                                variant,
                            )
                        })
                        .collect();
                    ordered.sort_by_key(|(tag, index, _)| tag.unwrap_or(*index as i64));
                    fol_lower::abi::AbiAggregateDecl::Entry {
                        name: abi_name,
                        variants: ordered
                            .into_iter()
                            .map(|(tag, _, variant)| {
                                (variant.name.clone(), tag, variant.payload_type)
                            })
                            .collect(),
                    }
                }
                fol_lower::LoweredTypeDeclKind::Alias { .. } => continue,
            };
            records.insert(declaration.runtime_type, projected);
        }
    }
    records
}

/// Build the surface for one artifact's allowlist.
pub fn resolve_surface(
    session: &BackendSession,
    artifact: &str,
    major: u32,
    minor: u32,
    exports: &[AbiExportRequest],
    target: fol_types::ResolvedTarget,
) -> BackendResult<ResolvedAbiSurface> {
    let records = record_declarations(session);
    let projection = fol_lower::abi::project_exports(
        session.workspace().type_table(),
        &records,
        exports,
        |path| resolve_signature(session, path),
    );

    if !projection.is_clean() {
        // Every rejection, not just the first: one build round should show a
        // caller everything that has to change.
        let detail = projection
            .rejections
            .iter()
            .map(|classification| {
                let code = classification.rejection.diagnostic_code();
                format!("  [{code}] {classification}")
            })
            .collect::<Vec<_>>()
            .join("\n");
        return Err(BackendError::new(
            BackendErrorKind::InvalidInput,
            format!("the ABI export surface is not projectable:\n{detail}"),
        ));
    }

    let surface = ResolvedAbiSurface {
        artifact: artifact.to_string(),
        major,
        minor,
        interface: projection.template.resolve(target),
    };
    if surface.interface.target.supports_freestanding_c_archive() {
        validate_freestanding_surface(&surface)?;
    }
    Ok(surface)
}

fn validate_freestanding_surface(surface: &ResolvedAbiSurface) -> BackendResult<()> {
    use fol_abi::AbiType;
    for (_, ty) in surface.interface.types.iter() {
        let portable = match ty {
            AbiType::Scalar(_) | AbiType::Void => true,
            AbiType::Record {
                align: None,
                fields,
                ..
            } => !fields.is_empty(),
            _ => false,
        };
        if !portable {
            return Err(BackendError::new(
                BackendErrorKind::Unsupported,
                format!(
                    "freestanding C export does not support ABI type '{}'",
                    ty.kind_name()
                ),
            ));
        }
    }
    Ok(())
}
