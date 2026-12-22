//! Resolving a build artifact's export allowlist into a `ResolvedAbiSurface`.
//!
//! The allowlist names FOL routines by path; this finds each one in the lowered
//! workspace, projects its signature, and produces the surface the header, the
//! manifest, and the wrappers are all generated from. Generating any of the
//! three from a different source is how a header and a library come to disagree.

use crate::model::EmittedRustFile;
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

fn namespace_module_path(plan: &crate::layout::NamespaceLayoutPlan) -> String {
    plan.relative_file
        .trim_end_matches(".rs")
        .trim_end_matches("/mod")
        .replace('/', "::")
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

fn internal_path(session: &BackendSession, path: &str) -> Option<String> {
    let namespaces = crate::layout::plan_namespace_layouts(session);
    let (package, routine) = find_exported_routine(session, path)?;
    let source_unit_id = routine.source_unit_id?;
    let namespace = namespaces.iter().find(|plan| {
        plan.package_identity == package.identity && plan.source_unit_ids.contains(&source_unit_id)
    })?;
    Some(format!(
        "crate::packages::{}::{}::{}",
        crate::mangle_package_module_name(&package.identity),
        namespace_module_path(namespace),
        crate::mangle_routine_name(&package.identity, routine.id, &routine.name)
    ))
}

fn abi_aggregate_names(
    session: &BackendSession,
) -> std::collections::BTreeMap<(fol_resolver::PackageIdentity, fol_lower::LoweredTypeId), String> {
    let namespaces = crate::layout::plan_namespace_layouts(session);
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
                let ns_prefix = namespaces
                    .iter()
                    .find(|plan| {
                        plan.package_identity == package.identity
                            && plan.source_unit_ids.contains(&declaration.source_unit_id)
                    })
                    .map(|plan| namespace_module_path(plan).replace("::", "_"))
                    .unwrap_or_else(|| "root".to_string());
                format!("{ns_prefix}_{}", declaration.name)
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
                crate::sanitize_backend_ident(&package.identity.display_name)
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

fn internal_record_paths(
    session: &BackendSession,
    surface: &ResolvedAbiSurface,
) -> std::collections::BTreeMap<String, String> {
    let mut wanted = std::collections::BTreeSet::new();
    for (_, ty) in surface.interface.types.iter() {
        match ty {
            fol_abi::AbiType::Record { name, .. }
            | fol_abi::AbiType::Entry { name, .. }
            | fol_abi::AbiType::OpaqueHandle { name } => {
                wanted.insert(name.clone());
            }
            _ => {}
        }
    }

    let abi_names = abi_aggregate_names(session);
    let mut paths = std::collections::BTreeMap::new();
    let namespaces = crate::layout::plan_namespace_layouts(session);
    for package in session.workspace().packages() {
        for declaration in package.type_decls.values() {
            let abi_name = abi_names
                .get(&(package.identity.clone(), declaration.runtime_type))
                .cloned()
                .unwrap_or_else(|| declaration.name.clone());
            let matches_abi = wanted.contains(&abi_name);
            let matches_short = wanted.contains(&declaration.name);
            if !matches_abi && !matches_short {
                continue;
            }
            let Some(namespace) = namespaces.iter().find(|plan| {
                plan.package_identity == package.identity
                    && plan.source_unit_ids.contains(&declaration.source_unit_id)
            }) else {
                continue;
            };
            let rust_path = format!(
                "crate::packages::{}::{}::{}",
                crate::mangle_package_module_name(&package.identity),
                namespace_module_path(namespace),
                crate::mangle_type_name(
                    &package.identity,
                    declaration.runtime_type,
                    &declaration.name
                )
            );
            if matches_abi {
                paths.insert(abi_name, rust_path.clone());
            }
            if matches_short {
                paths.entry(declaration.name.clone()).or_insert(rust_path);
            }
        }
    }
    paths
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
            .map(|classification| format!("  {classification}"))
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

/// The generated Rust module holding every exported wrapper.
///
/// Emitted as its own file so the wrappers are visibly separate from the FOL
/// code they call, and so a reader can see the whole C surface in one place.
pub fn emit_wrapper_module(
    session: &BackendSession,
    surface: &ResolvedAbiSurface,
) -> BackendResult<EmittedRustFile> {
    let freestanding = surface.interface.target.supports_freestanding_c_archive();
    let mut contents = String::new();
    contents.push_str(
        "// Generated C ABI wrappers. Do not edit.\n\
         //\n\
         // Each wrapper owns the uniform status return, inbound scalar validation,\n\
         // panic containment, and the out-parameter rules. The FOL routines they call\n\
         // stay private and ID-mangled: a public symbol carries no internal ID.\n\n",
    );
    if !freestanding {
        contents.push_str("use fol_runtime as rt;\n");
        contents.push_str("use fol_runtime::memo as rt_model;\n\n");
    }
    // The `repr(C)` twins come first: every wrapper below converts through
    // them, and a reader sees the whole struct surface in one place.
    contents.push_str(&super::wrapper::render_record_structs(
        &surface.interface.types,
    ));

    let record_paths = internal_record_paths(session, surface);
    contents.push_str(&super::wrapper::render_handle_registries(
        &surface.interface.types,
        &record_paths,
    ));

    for routine in surface.interface.facing(fol_abi::AbiFacing::Export) {
        let path = internal_path(session, &routine.fol_path).ok_or_else(|| {
            BackendError::new(
                BackendErrorKind::InvalidInput,
                format!(
                    "export '{}' names no routine in this artifact",
                    routine.fol_path
                ),
            )
        })?;
        contents.push_str(&super::wrapper::render_wrapper_with_policy(
            &surface.interface.types,
            routine,
            &path,
            &record_paths,
            freestanding,
        ));
        contents.push('\n');
    }

    Ok(EmittedRustFile {
        path: "src/abi_exports.rs".to_string(),
        module_name: "abi_exports".to_string(),
        contents,
    })
}
